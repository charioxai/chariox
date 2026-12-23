// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MD-454: authenticate a complete frame before creating any DOM or resource.
import {validateMirrorStyle} from './browser-mirror-security.js'
import type {MirrorPacket,MirrorNode} from './browser-mirror-types.js'
export const mirrorFrameByteLimit=32*1024*1024,mirrorChunkByteLimit=192*1024
export type MirrorChunk={kind:'mirror_chunk';subscription_id:string;tab_id:string;generation:number;document_id:string;sequence:number;index:number;parts:number;frame_bytes:number;encoding:'gzip';transfer_bytes:number;frame_sha256:string;payload_base64:string}
const SHA256_HEX = /^[a-f0-9]{64}$/
const BASE64_PATTERN = /^[A-Za-z0-9+/]*={0,2}$/
const FRAME_CHANGED_RE = /\bMP-11: mirror frame changed before commit\b/

function validBoundedId(value: unknown): value is string {
  return typeof value === 'string' && value.length >= 1 && value.length <= 256
}

function decodeBase64Bytes(encoded: string): Uint8Array {
  const raw = atob(encoded)
  const bytes = new Uint8Array(raw.length)
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i)
  return bytes
}

const sha256 = async (bytes: Uint8Array): Promise<string> => {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes as Uint8Array<ArrayBuffer>))
  let out = ''
  for (let i = 0; i < digest.length; i++) {
    const b = digest[i]!
    out += (b < 16 ? '0' : '') + b.toString(16)
  }
  return out
}

export class MirrorFrameAssembler {
 private header:MirrorChunk|null=null
 private pieces:Uint8Array[]=[]
 clear():void{this.header=null;this.pieces=[]}
 async push(chunk:MirrorChunk):Promise<MirrorPacket|null>{
  try {
   if(chunk.kind!=='mirror_chunk'||!Number.isSafeInteger(chunk.generation)||chunk.generation<0
    ||!validBoundedId(chunk.subscription_id)||!validBoundedId(chunk.tab_id)||!validBoundedId(chunk.document_id)
    ||!Number.isSafeInteger(chunk.sequence)||chunk.sequence<1||!Number.isSafeInteger(chunk.frame_bytes)||chunk.frame_bytes<1||chunk.frame_bytes>mirrorFrameByteLimit
    ||!Number.isSafeInteger(chunk.index)||chunk.index<0||!Number.isSafeInteger(chunk.parts)||chunk.encoding!=='gzip'
    ||!Number.isSafeInteger(chunk.transfer_bytes)||chunk.transfer_bytes<1||chunk.transfer_bytes>mirrorFrameByteLimit
    ||chunk.parts!==Math.ceil(chunk.transfer_bytes/mirrorChunkByteLimit)||chunk.index>=chunk.parts
    ||!SHA256_HEX.test(chunk.frame_sha256)||typeof chunk.payload_base64!=='string'
    ||chunk.payload_base64.length>mirrorChunkByteLimit*4/3+4||chunk.payload_base64.length%4!==0||!BASE64_PATTERN.test(chunk.payload_base64))throw Error('invalid mirror chunk bounds')
   const h=this.header
   if(h&&(chunk.subscription_id!==h.subscription_id||chunk.tab_id!==h.tab_id||chunk.generation!==h.generation||chunk.document_id!==h.document_id
    ||chunk.sequence!==h.sequence||chunk.parts!==h.parts||chunk.frame_bytes!==h.frame_bytes||chunk.encoding!==h.encoding
    ||chunk.transfer_bytes!==h.transfer_bytes||chunk.frame_sha256!==h.frame_sha256))throw Error('mixed mirror chunk frame')
   if(chunk.index!==this.pieces.length)throw Error('missing or repeated mirror chunk')
   this.header??=chunk
   const bytes=decodeBase64Bytes(chunk.payload_base64)
   if(bytes.length!==Math.min(mirrorChunkByteLimit,chunk.transfer_bytes-chunk.index*mirrorChunkByteLimit))throw Error('truncated mirror chunk')
   this.pieces.push(bytes)
   if(chunk.index+1<chunk.parts)return null
   const transfer=new Uint8Array(chunk.transfer_bytes);let offset=0;for(let i=0;i<this.pieces.length;i++){const piece=this.pieces[i]!;transfer.set(piece,offset);offset+=piece.length}
   const reader=new Blob([transfer as Uint8Array<ArrayBuffer>]).stream().pipeThrough(new DecompressionStream('gzip')).getReader()
   const frame=new Uint8Array(chunk.frame_bytes);let at=0
   try{while(true){const {done,value}=await reader.read();if(done)break;if(value.length>frame.length-at)throw Error('mirror decompression exceeds memory budget');frame.set(value,at);at+=value.length}}catch(error){await reader.cancel().catch(()=>{});throw error}finally{reader.releaseLock()}
   if(at!==frame.length)throw Error('truncated mirror frame')
   if(await sha256(frame)!==chunk.frame_sha256)throw Error('mirror frame digest mismatch')
   const wire=JSON.parse(new TextDecoder('utf-8',{fatal:true}).decode(frame)) as Omit<MirrorPacket,'nodes'>&{styles:Record<string,string>[];nodes:Array<MirrorNode&{style_ref?:number}>}
   if(wire.subscription_id!==chunk.subscription_id||wire.tab_id!==chunk.tab_id||wire.generation!==chunk.generation||wire.document_id!==chunk.document_id||wire.sequence!==chunk.sequence)throw Error('foreign mirror frame')
   if(!Array.isArray(wire.styles)||wire.styles.length>100000||!Array.isArray(wire.nodes)||wire.nodes.length>100000)throw Error('mirror working set bounds')
   for(let i=0;i<wire.styles.length;i++){const style=wire.styles[i];if(!style||typeof style!=='object'||Array.isArray(style))throw Error('invalid mirror CSS map');validateMirrorStyle(style)}
   const nodes:MirrorNode[]=new Array(wire.nodes.length)
   for(let i=0;i<wire.nodes.length;i++){
    const node=wire.nodes[i]!
    if(node.style_ref===undefined){nodes[i]=node;continue}
    if(node.style||!Number.isSafeInteger(node.style_ref)||node.style_ref<0||!wire.styles[node.style_ref])throw Error('invalid mirror CSS reference')
    const {style_ref,...record}=node
    nodes[i]={...record,style:wire.styles[style_ref]!}
   }
   const {styles,...packet}=wire
   this.clear();return {...packet,nodes}
  }catch(error){this.clear();throw error}
 }
}

// Observation-only: no partial frame may reach the renderer or input epoch.
export async function readMirrorFrame(read:(cursor:number|null,restarted:boolean)=>Promise<MirrorPacket|MirrorChunk>,subscription:string,tab:string,generation:number):Promise<MirrorPacket>{
 const assembler=new MirrorFrameAssembler();let cursor:number|null=null,restarted=false
 while(true){
  let value:MirrorPacket|MirrorChunk
  try{value=await read(cursor,restarted)}catch(error){
   assembler.clear()
   if(!restarted&&error instanceof Error&&FRAME_CHANGED_RE.test(error.message)){
    restarted=true;cursor=null;await new Promise(resolve=>setTimeout(resolve,50));continue
   }
   throw error
  }
  if(value.subscription_id!==subscription||value.tab_id!==tab||value.generation!==generation)throw Error('foreign mirror packet')
  if('kind'in value&&value.kind==='mirror_chunk'){
   const packet=await assembler.push(value);if(packet)return packet;cursor=value.index;continue
  }
  if(cursor!==null)throw Error('mirror chunk interrupted by unrelated packet')
  return value as MirrorPacket
 }
}
