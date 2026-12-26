// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: prepare the default native H.264 encoder in kernel-owned state.
import path from 'node:path';
import {spawn} from 'node:child_process';
import {fileURLToPath} from 'node:url';

// The kernel's probe stops its own codec load at 15 s and answers 75; this guard only catches a probe that does not.
const setups=new Map(),probeArgs=['--display-native-codec-probe'],probeGuardMs=20_000,LOADING=Symbol('codec_loading');
export const DEFAULT_CODEC_WAIT_MS=1_500;
const installer=fileURLToPath(new URL('./install-display-codec.py',import.meta.url));

export function runCodecCommand(command,args,environment,timeoutMs){
 return new Promise(resolve=>{
  const child=spawn(command,args,{env:environment,stdio:['ignore','pipe','pipe']});
  let stdout='',stderr='',expired=false,spawnError,settled=false;
  const finish=code=>{
   if(settled)return;
   settled=true;
   clearTimeout(timer);
   resolve({code,stdout,stderr,expired,error:spawnError});
  };
  const timer=setTimeout(()=>{
   expired=true;
   child.stdout.destroy();
   child.stderr.destroy();
   if(Number.isSafeInteger(child.pid)&&child.pid>1){
    try{child.kill('SIGKILL');}catch(error){if(error?.code!=='ESRCH')throw error;}
   }
  },timeoutMs);
  child.stdout.on('data',chunk=>{
   if(stdout.length<16_384)stdout+=chunk.toString().slice(0,16_384-stdout.length);
  });
  child.stderr.on('data',chunk=>{
   if(stderr.length<16_384)stderr+=chunk.toString().slice(0,16_384-stderr.length);
  });
  child.once('error',error=>{spawnError=error;finish(null);});
  child.once('close',code=>finish(code));
 });
}

async function prepare({worker,python,root,environment,execute,explicit}){
 const initial=await execute(worker,probeArgs,environment,probeGuardMs);
 if(initial.error)throw Error('codec probe spawn');
 // 75: the kernel's probe stopped a codec load at its own deadline; a later setup asks again, nothing is installed.
 if(initial.expired||initial.code===75)throw Error('codec probe timeout');
 if(initial.code===0)return undefined;
 // Row 497: the codec library itself does not load (missing/mismatched bundled FFmpeg or opt-in x264): no retry or
 // OpenH264 download changes that. Anything else (a missing OpenH264, a timeout, a failed download) stays retryable.
 if(/^MD-DISPLAY: native stage native_codec_incompatible$/m.test(initial.stderr))throw Object.assign(Error('codec incompatible'),{incompatible:true});
 // An explicit OpenH264 library or encoder is the operator's choice: nothing is downloaded in its place.
 if(explicit)throw Error('codec probe');
 const installed=await execute(python,[installer,'--root',root],environment,45_000);
 const codec=installed.stdout.trim(),expected=path.join(root,'libopenh264.so.8');
 if(installed.error||installed.expired||installed.code!==0||codec!==expected)throw Error('codec install');
 const verified=await execute(worker,probeArgs,{...environment,CHARIOX_BROWSER_DISPLAY_OPENH264:codec},probeGuardMs);
 if(verified.error||verified.expired||verified.code!==0)throw Error('codec probe');
 return codec;
}

export async function prepareNativeCodecEnvironment({worker,environment=process.env,python=environment.CHARIOX_BROWSER_DISPLAY_PYTHON||'python3',run:execute=runCodecCommand,waitMs=Infinity}={}){
 const explicit=Boolean(environment.CHARIOX_BROWSER_DISPLAY_OPENH264||environment.CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER);
 const root=environment.CHARIOX_BROWSER_DISPLAY_CODEC_ROOT;
 if(!path.isAbsolute(worker??'')||!explicit&&!path.isAbsolute(root??''))throw Object.assign(Error('MP-08/MP-10: native browser display codec state is unavailable; retry after kernel setup'),{nativeStage:'native_codec_unavailable'});
 const key=[worker,root,python,environment.CHARIOX_BROWSER_DISPLAY_OPENH264,environment.CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER].join('\0');
 let setup=setups.get(key);
 if(!setup){
  setup=prepare({worker,python,root,environment,execute,explicit});
  setups.set(key,setup);
  setup.catch(()=>{if(setups.get(key)===setup)setups.delete(key);});
 }
 let timer;
 try{
  const codec=Number.isFinite(waitMs)
   ? await Promise.race([setup,new Promise(resolve=>{timer=setTimeout(()=>resolve(LOADING),Math.max(0,waitMs));})])
   : await setup;
  if(codec===LOADING)throw Object.assign(Error('MP-08/MP-10: native browser display codec is loading in the background; retry shortly'),{nativeStage:'native_codec_unavailable',codecLoading:true});
  return codec?{...environment,CHARIOX_BROWSER_DISPLAY_OPENH264:codec}:environment;
 }catch(error){
  if(error?.codecLoading)throw error;
  if(error?.incompatible)throw Object.assign(Error('MP-08/MP-10: this kernel\'s native video codec library does not load on its host; run a kernel built for this host'),{nativeStage:'native_codec_incompatible'});
  throw Object.assign(Error('MP-08/MP-10: native browser display codec setup failed; check bundled release codec libraries and network access for Cisco OpenH264, then retry'),{nativeStage:'native_codec_unavailable'});
 }finally{
  if(timer!==undefined)clearTimeout(timer);
 }
}

export function warmNativeCodecEnvironment(options={}){
 void prepareNativeCodecEnvironment({...options,waitMs:Infinity}).catch(()=>{});
}
