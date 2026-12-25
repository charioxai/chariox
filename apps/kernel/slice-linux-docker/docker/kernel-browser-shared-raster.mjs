// MP-08/MP-10/MP-11: pooled immutable leases over private kernel-owned shm files.
import {openSync,readSync,closeSync,fstatSync,constants} from 'node:fs';
import path from 'node:path';
// MP-08/MP-10: matches the native worker's RASTER_SLOTS.
export const rasterSlots=6;
export class SharedRasterPool {
 constructor(root,release,geometry=null){
  const maxHeight=geometry?.desktop===true?2816:1600;
  if(geometry&&(![geometry.width,geometry.height].every(Number.isSafeInteger)||
    geometry.width<2||geometry.width>2560||geometry.height<2||geometry.height>maxHeight||
    geometry.width%2||geometry.height%2))throw Error('MP-11: native region geometry');
  this.geometry=geometry?Object.freeze({width:geometry.width,height:geometry.height}):null;
  this.root=root;this.release=release;this.slots=new Map();
 }
 apply(header){
  const {slot,serial,width,height,signature}=header;
  if(!Number.isSafeInteger(slot)||slot<0||slot>=rasterSlots||this.slots.has(slot)||
     !Number.isSafeInteger(serial)||serial<1||!(this.geometry?width===this.geometry.width&&height===this.geometry.height:
       [[1280,800],[2560,1600],[1920,1080]].some(([w,h])=>width===w&&height===h)))throw Error('MP-11: shared raster lease bound');
  const shared={path:path.join(this.root,String(slot)),length:width*height*4};
  let refs=1,retired=false,snapshot,descriptor;
  const checkedFile=()=>{
    if(retired)throw Error('MP-11: retired raster');
    const opened=descriptor===undefined;
    const fd=opened?openSync(shared.path,constants.O_RDONLY|constants.O_NOFOLLOW):descriptor;
    try{
      const info=fstatSync(fd);
      if(!info.isFile()||info.uid!==process.getuid()||info.mode&0o077||info.size!==shared.length)throw Error('MP-11: shared region owner/size');
      if(opened)descriptor=fd;
      return fd;
    }catch(error){
      if(opened)closeSync(fd);
      throw error;
    }
  };
  const readAll=()=>{
    const file=checkedFile(),data=Buffer.allocUnsafe(shared.length);
    let offset=0;while(offset<data.length){const n=readSync(file,data,offset,data.length-offset,offset);if(n<=0)throw Error('MP-11: shared raster truncated');offset+=n;}
    return data;
  };
  const raw={...header,shared,length:shared.length,format:'bgr0'};
  delete raw.slot;
  Object.defineProperties(raw,{
   pixels:{get:()=>{if(retired)throw Error('MP-11: retired raster');return snapshot??=readAll();}},
   // MP-08/MP-10: mask a detached private copy directly. Materializing and
   // then cloning the16MiB attestation cache doubled allocation at DPR2.
   copyPixels:{value:()=>readAll()},
   readRegion:{value:(x,y,w,h)=>{
    if(retired)throw Error('MP-11: retired raster');
    if(![x,y,w,h].every(Number.isSafeInteger)||x<0||y<0||w<1||h<1||x+w>width||y+h>height||w*h>32768)throw Error('MP-11: shared region bound');
    checkedFile();
    const data=Buffer.alloc(w*h*4);
    for(let row=0;row<h;row++)if(readSync(descriptor,data,row*w*4,w*4,((y+row)*width+x)*4)!==w*4)throw Error('MP-11: shared region truncated');
    return data;
   }},
   retain:{value:()=>{if(retired)throw Error('MP-11: retired raster');refs++}},
   release:{value:()=>{
    if(refs<1)throw Error('MP-11: duplicate raster release');
    if(--refs===0){
     retired=true;snapshot=undefined;
     const fd=descriptor;descriptor=undefined;
     this.slots.delete(slot);
     try{if(fd!==undefined)closeSync(fd);}
     finally{this.release(slot,serial);}
    }
   }},
  });
  this.slots.set(slot,raw);return raw;
 }
}
