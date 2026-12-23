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
/** A decoded picture as the browser hands it out without a graphics card. */
const decoded=(width,height,byte,{slow}={})=>({timestamp:0,format:'I420',displayWidth:width,displayHeight:height,visibleRect:{x:0,y:0,width,height},colorSpace:{matrix:'smpte170m',fullRange:false},clone(){return this},close(){},
 async copyTo(raw){await slow;for(let i=0;i<raw.length;i++)raw[i]=byte(i);}});
const BROWSER=[[[16,128,128],[0,0,0]],[[235,128,128],[255,255,255]],[[81,90,240],[254,0,0]],[[145,54,34],[0,255,2]],[[41,240,110],[0,0,253]],[[120,170,90],[60,136,205]],[[200,100,150],[249,207,158]]];
class Pixels{constructor(width,height){this.width=width;this.height=height;this.data=new Uint8ClampedArray(width*height*4);}}
test('row 1448 the worker turns a picture into RGB as the standard says and exactly as the browser does, repeated pixels too',async()=>{
 globalThis.ImageData=Pixels;
 try{
  const {OwnColours}=await import('./decoder-worker.mjs'),own=new OwnColours(),width=16,height=4,luma=width*height;
  // The first row changes all the time, the others are flat with one other pixel; the colours change in the middle.
  const byte=i=>i<16?16+i*13:i<luma?(i===37?16:180):(i-luma)%8<4?90:170,frame=decoded(width,height,byte);
  assert.equal(own.accepts(frame,width,height),true);const {data}=await own.convert(frame,width,height);
  for(let y=0;y<height;y++)for(let x=0;x<width;x++){
   const chroma=(y>>1)*8+(x>>1),l=1.164384*(byte(y*width+x)-16),u=byte(luma+chroma)-128,v=byte(luma+luma/4+chroma)-128;
   const right=[l+1.596027*v,l-.391762*u-.812968*v,l+2.017232*u,255].map(value=>Math.max(0,Math.min(255,value)));
   right.forEach((value,i)=>assert.ok(Math.abs(data[(y*width+x)*4+i]-value)<=2,`pixel ${x},${y} channel ${i}: ${data[(y*width+x)*4+i]} instead of ${value}`));
  }
  // What Chrome's drawImage makes of single pixels (y, u, v): read from its canvas.
  for(const [yuv,rgb] of BROWSER){const one=await new OwnColours().convert(decoded(4,2,i=>i<8?yuv[0]:i<10?yuv[1]:yuv[2]),4,2);assert.deepEqual([...one.data.slice(0,3)],rgb,`${yuv}`);}
  // The next picture differs in one luma pixel of row 2 and in the colour of rows 2 and 3 at the end: the rest stays, that changes.
  const changed=i=>i===2*width+5?40:i===luma+luma/4+15?60:byte(i),second=new Uint8ClampedArray((await own.convert(decoded(width,height,changed),width,height)).data);
  const fresh=(await new OwnColours().convert(decoded(width,height,changed),width,height)).data;assert.deepEqual(second,fresh);
  assert.deepEqual((await own.convert(frame,width,height)).data,(await new OwnColours().convert(frame,width,height)).data,'and back again');
  for(const other of [{format:'NV12'},{colorSpace:{matrix:'bt709',fullRange:false}},{colorSpace:{matrix:'smpte170m',fullRange:true}},{visibleRect:{x:0,y:2,width,height}}])assert.equal(own.accepts({...frame,...other},width,height),false);
 }finally{delete globalThis.ImageData;}
});
for(const card of [false,true])test(`row 1448 ${card?'with a graphics card the browser draws every picture':'without a graphics card the pictures right after a press are drawn without the browser, in their order'}`,()=>inWorker(async({send,posted,show})=>{
 globalThis.ImageData=Pixels;globalThis.OffscreenCanvas=class{getContext(){return card?{getExtension:()=>null}:null}};
 try{
  const log=[],sink=canvasOf(1,1),kind=sink.getContext('2d');kind.drawImage=()=>log.push('browser');kind.putImageData=()=>log.push('own');
  let release;const slow=new Promise(resolve=>{release=resolve});let count=0;
  const plain=globalThis.VideoDecoder;globalThis.VideoDecoder=class extends plain{decode(chunk){const nth=++count;queueMicrotask(()=>this.callbacks.output({...decoded(320,200,()=>128,nth===2?{slow}:{}),timestamp:chunk.timestamp}))}};
  send({op:'canvas',canvas:sink});send({op:'front',canvas:canvasOf(1,1),on:false});
  await show();assert.deepEqual(log,['browser'],'nobody pressed');
  send({op:'front',on:true});await settled();await show();await show();
  if(!card)assert.deepEqual([log.length,posted.length],[1,1],'the next picture waits for the one before it');
  release();await settled();await settled();
  assert.deepEqual(log.slice(1),card?['browser','browser']:['own','own']);assert.deepEqual(posted.map(message=>message.id),[1,2,3]);
  send({op:'front',on:false});await settled();await show();assert.equal(log.at(-1),'browser');
 }finally{delete globalThis.ImageData;delete globalThis.OffscreenCanvas;}
}));
