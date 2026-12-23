// Row 1448: without a graphics card the viewer converts and draws only the part of a picture that changed.
import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import vm from 'node:vm';
import {changedPart,PartPainter} from './decoder-worker.mjs';
const W=200,H=40;
// A picture as three planes; `set(x,y,value)` changes one pixel's brightness, `tint` one 2x2 block's colour.
const picture=(base=null)=>{
 const y=base?base.y.slice():new Uint8Array(W*H).fill(16),u=base?base.u.slice():new Uint8Array(W*H/4).fill(128),v=base?base.v.slice():new Uint8Array(W*H/4).fill(128);
 const p={y,u,v,set(px,py,n){y[py*W+px]=n;return p;},tint(px,py,n){v[(py>>1)*W/2+(px>>1)]=n;return p;}};return p;
};
// RGB stand-in: every pixel depends on its own brightness and its block's two colour values, as in the real conversion.
const rgb=(p,x,y)=>[p.y[y*W+x],p.u[(y>>1)*W/2+(x>>1)],p.v[(y>>1)*W/2+(x>>1)],255];
const frame=(p,{format='I420',copyWait=null,size=[W,H]}={})=>({format,visibleRect:{x:0,y:0,width:size[0],height:size[1]},displayWidth:size[0],displayHeight:size[1],timestamp:0,close(){},clone(){return this;},
 async copyTo(target,options){
  await copyWait;
  if(options.format==='RGBX'){const r=options.rect;if(r.x%2||r.y%2)throw new TypeError('rect is not sample-aligned');assert.equal(target.byteLength,r.width*r.height*4);for(let y=0;y<r.height;y++)for(let x=0;x<r.width;x++)target.set(rgb(p,r.x+x,r.y+y),(y*r.width+x)*4);return;}
  const bytes=new Uint8Array(target.buffer);
  [[p.y,W,H],[p.u,W/2,H/2],[p.v,W/2,H/2]].forEach(([plane,w,h],i)=>{const{offset,stride}=options.layout[i];for(let y=0;y<h;y++)bytes.set(plane.subarray(y*w,y*w+(w===W?size[0]:size[0]/2)),offset+y*stride);});
 },picture:p});
const screen=()=>{
 const pixels=new Uint8Array(W*H*4),calls=[];
 return {pixels,calls,clearRect(){},drawImage(f){calls.push('whole');for(let y=0;y<H;y++)for(let x=0;x<W;x++)pixels.set(rgb(f.picture,x,y),(y*W+x)*4);},
  putImageData(image,left,top){calls.push([left,top,image.width,image.height]);for(let y=0;y<image.height;y++)for(let x=0;x<image.width;x++)pixels.set(image.data.subarray((y*image.width+x)*4,(y*image.width+x+1)*4),((top+y)*W+left+x)*4);}};
};
class ImageDataStub{constructor(data,width,height){Object.assign(this,{data,width,height});}}
const shows=(s,p)=>{for(let y=0;y<H;y++)for(let x=0;x<W;x++)assert.deepEqual([...s.pixels.subarray((y*W+x)*4,(y*W+x+1)*4)],rgb(p,x,y),`pixel ${x},${y}`);};
const withImageData=async run=>{const prior=globalThis.ImageData;globalThis.ImageData=ImageDataStub;try{await run();}finally{globalThis.ImageData=prior;}};

test('row 1448 the changed part covers every changed pixel, up to the picture edges',async()=>{
 const stride=256,luma=stride*H,words=async p=>{const o=new Uint32Array(luma*3/8);await frame(p).copyTo(o,{layout:[{offset:0,stride},{offset:luma,stride:stride/2},{offset:luma*5/4,stride:stride/2}]});return o;};
 const a=picture(),base=await words(a),part=async p=>changedPart(await words(p),base,W,H,stride);
 assert.equal(await part(picture(a)),null);
 assert.deepEqual(await part(picture(a).set(0,0,90)),{x:0,y:0,width:4,height:2});
 assert.deepEqual(await part(picture(a).set(W-1,H-1,90)),{x:196,y:H-2,width:4,height:2});
 assert.deepEqual(await part(picture(a).tint(50,21,90)),{x:48,y:20,width:8,height:2});
 assert.deepEqual(await part(picture(a).set(17,5,90).tint(120,30,90)),{x:16,y:4,width:112,height:28});
});

test('row 1448 part-wise painting shows exactly the picture that whole drawing shows',()=>withImageData(async()=>{
 const s=screen(),painter=new PartPainter(s);let p=picture(),seed=7;const random=n=>(seed=(seed*48271)%2147483647)%n;
 await painter.paint(frame(p),W,H);shows(s,p);assert.deepEqual(s.calls,['whole']);
 for(let round=0;round<60;round++){
  p=picture(p);const x=random(W),y=random(H),w=1+random(60),h=1+random(12);
  for(let j=y;j<Math.min(H,y+h);j++)for(let i=x;i<Math.min(W,x+w);i++){p.set(i,j,random(256));if(round%2)p.tint(i,j,random(256));}
  await painter.paint(frame(p),W,H);shows(s,p);
 }
 assert(s.calls.slice(1).every(c=>c!=='whole'),'small changes are never drawn whole');
 s.calls.length=0;await painter.paint(frame(p),W,H);assert.deepEqual(s.calls,[],'an equal picture needs no drawing');
}));

test('row 1448 a large change, another pixel format, a new size or a cleared canvas is drawn whole',()=>withImageData(async()=>{
 const s=screen(),painter=new PartPainter(s);let p=picture();await painter.paint(frame(p),W,H);
 p=picture(p);p.y.fill(77);await painter.paint(frame(p),W,H);shows(s,p);
 p=picture(p).set(3,3,1);await painter.paint(frame(p,{format:'NV12'}),W,H);shows(s,p);
 p=picture(p).set(9,9,1);await painter.paint(frame(p),W,H);shows(s,p);
 painter.forget();s.pixels.fill(0);p=picture(p).set(5,5,1);await painter.paint(frame(p),W,H);shows(s,p);
 assert.deepEqual(s.calls,Array(5).fill('whole'));
}));

test('row 1448 a change of one odd line stays a part, also after the picture became a little narrower',()=>withImageData(async()=>{
 const s=screen(),painter=new PartPainter(s);let p=picture();for(let x=0;x<W;x++)for(let y=0;y<H;y++)p.set(x,y,(x*7+y*3)%200);
 await painter.paint(frame(p),W,H);p=picture(p).set(30,7,201);await painter.paint(frame(p),W,H);shows(s,p);
 assert.deepEqual(s.calls,['whole',[28,6,4,2]]);
 const narrow=W-6,size=[narrow,H];s.calls.length=0;
 await painter.paint(frame(p,{size}),narrow,H);
 for(const x of[31,33]){p=picture(p).set(x,11,x);await painter.paint(frame(p,{size}),narrow,H);}
 await painter.paint(frame(p,{size}),narrow,H);
 assert.deepEqual(s.calls,['whole',[28,10,4,2],[32,10,4,2]],'the old width leaves nothing behind that looks like a change');
}));

test('row 1448 after a failed copy nothing is compared with the picture that never reached the canvas',()=>withImageData(async()=>{
 const s=screen(),painter=new PartPainter(s),first=picture();await painter.paint(frame(first),W,H);
 const lost=picture(first).set(40,8,200),broken=frame(lost),copy=broken.copyTo.bind(broken);
 broken.copyTo=async(target,options)=>{if(options.format)throw Error('lost');return copy(target,options);};
 await assert.rejects(painter.paint(broken,W,H));
 await painter.paint(frame(lost),W,H);shows(s,lost);
}));

const source=readFileSync(new URL('./decoder-worker.mjs',import.meta.url),'utf8');
function worker({card=false}={}){
 const s=screen(),decoders=[],messages=[];class Scope{static[Symbol.hasInstance](){return true}}
 const scope=new Scope();Object.assign(scope,{WorkerGlobalScope:Scope,self:scope,performance,ImageData:ImageDataStub,postMessage:m=>messages.push(m),EncodedVideoChunk:class{constructor(v){Object.assign(this,v)}},
  OffscreenCanvas:class{getContext(){return card?{getExtension:()=>null}:null}},
  VideoDecoder:class{constructor(c){this.c=c;this.state='unconfigured';decoders.push(this)}configure(){this.state='configured'}decode(chunk){this.at=chunk.timestamp}close(){this.state='closed'}}});
 vm.runInNewContext(source.slice(0,source.indexOf('export class')),scope);
 const canvas={width:W,height:H,getContext:()=>s};scope.onmessage({data:{op:'canvas',canvas}});let id=0;
 return {s,messages,canvas,send:data=>scope.onmessage({data}),show(f,extra={}){id++;scope.onmessage({data:{id,channel:8,codec:'avc1.420033',key:id===1,sequence:id,width:W,height:H,cssWidth:W,cssHeight:H,sink:true,bytes:new Uint8Array([1]),...extra}});const d=decoders.at(-1);f.timestamp=d.at;d.c.output(f);}};
}
const settled=()=>new Promise(resolve=>setTimeout(resolve,20));
test('row 1448 the worker keeps picture order while a copy is waiting',async()=>{
 const w=worker(),gate=Promise.withResolvers();const a=picture(),b=picture(a).set(20,4,200),c=picture(b).set(20,4,60).set(90,30,99);
 w.show(frame(a));await settled();w.show(frame(b,{copyWait:gate.promise}));w.show(frame(c));await settled();
 assert.deepEqual(w.s.calls,['whole'],'the third picture waits for the second');
 gate.resolve();await settled();shows(w.s,c);assert.equal(w.s.calls.length,3);assert.equal(w.messages.filter(m=>m.error).length,0);
});
test('row 1448 the worker draws a picture whole when its copy fails, and with a graphics card always',async()=>{
 const w=worker(),a=picture(),b=picture(a).set(20,4,200);w.show(frame(a));await settled();
 const broken=frame(b);broken.copyTo=async()=>{throw Error('lost')};w.show(broken);await settled();shows(w.s,b);
 assert.equal(w.messages.filter(m=>m.error).length,0);
 const g=worker({card:true});g.show(frame(a));g.show(frame(b));await settled();assert.deepEqual(g.s.calls,['whole','whole']);shows(g.s,b);
});
test('row 1448 the front canvas stays empty until the marked picture, then follows, and is empty again at the end',async()=>{
 const w=worker(),log=[],front={width:1,height:1};front.getContext=()=>({canvas:front,drawImage(from){assert.equal(from,w.canvas);log.push(`${front.width}x${front.height}`)},clearRect(){log.push('empty')}});
 w.send({op:'front',canvas:front,on:false});const a=picture(),b=picture(a).set(20,4,200);
 w.show(frame(a),{reveal:true});await settled();assert.deepEqual(log,[],'nobody pressed anything: the page shows the picture itself');
 w.send({op:'front',on:true});w.show(frame(b));await settled();assert.deepEqual(log,['empty'],'a picture for the hidden copy is not shown');
 w.show(frame(a),{reveal:true});await settled();w.show(frame(b));await settled();assert.deepEqual(log,['empty','200x40','200x40']);
 w.send({op:'front',on:false});w.show(frame(a));await settled();assert.deepEqual(log.slice(3),['empty']);
 assert.equal(w.messages.filter(m=>m.error).length,0);assert.equal(w.messages.length,5,'every picture is answered as before');
});
