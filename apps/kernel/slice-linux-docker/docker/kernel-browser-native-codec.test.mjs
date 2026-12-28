// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: native readback setup provisions OpenH264 once and retries failures.
import test from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import {prepareNativeCodecEnvironment,runCodecCommand,warmNativeCodecEnvironment} from './kernel-browser-native-codec.mjs';
import {hostFailureMessage} from './kernel-browser-error-label.mjs';

test('MP-08/MP-10 installs a missing default codec before retrying the native worker probe and reuses it',async()=>{
 const calls=[],environment={CHARIOX_BROWSER_DISPLAY_CODEC_ROOT:'/kernel/state/browser/display-codecs'};
 const run=async(command,args,env)=>{
  calls.push({command,args,env});
  if(args[0]==='--display-native-codec-probe')return {code:env.CHARIOX_BROWSER_DISPLAY_OPENH264?0:1,stdout:'',stderr:''};
  return {code:0,stdout:'/kernel/state/browser/display-codecs/libopenh264.so.8\n',stderr:''};
 };
 const options={worker:'/kernel/chariox-kernel',python:'python3',environment,run};
 const result=await prepareNativeCodecEnvironment(options);
 assert.equal(result.CHARIOX_BROWSER_DISPLAY_OPENH264,'/kernel/state/browser/display-codecs/libopenh264.so.8');
 assert.deepEqual([calls[0].args[0],path.basename(calls[1].args[0]),calls[2].args[0]],['--display-native-codec-probe','install-display-codec.py','--display-native-codec-probe']);
 assert.equal(path.basename(calls[1].args[0]),'install-display-codec.py');
 assert.deepEqual(calls[1].args.slice(1),['--root','/kernel/state/browser/display-codecs']);
 assert.equal(environment.CHARIOX_BROWSER_DISPLAY_OPENH264,undefined,'the parent environment stays untouched');
 assert.equal((await prepareNativeCodecEnvironment(options)).CHARIOX_BROWSER_DISPLAY_OPENH264,result.CHARIOX_BROWSER_DISPLAY_OPENH264);
 assert.equal(calls.length,3,'a warm process reuses the successful probe and install');
});

// Row 497 review: an explicit OpenH264 or encoder choice downloads nothing, but its codec library is still probed: a
// library that does not load (a missing x264 soname) is incompatible, a timed-out or failed probe stays retryable.
test('Row 497 explicit library and encoder overrides are probed and classified without codec setup',async()=>{
 const abi='MD-DISPLAY: native codec unavailable: opt-in libx264 requires libx264.so.164 (not found)\nMD-DISPLAY: native stage native_codec_incompatible\n';
 for(const environment of [
  {CHARIOX_BROWSER_DISPLAY_OPENH264:'/owned/custom/libopenh264.so.8'},
  {CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER:'libx264'},
 ]){
  const calls=[];
  const probed=answer=>async(command,args,env)=>{calls.push({args,env});assert.equal(args[0],'--display-native-codec-probe','an explicit choice downloads nothing');return answer;};
  assert.equal(await prepareNativeCodecEnvironment({worker:'/kernel/worker',environment,run:probed({code:0,stdout:'',stderr:''})}),environment);
  assert.equal(calls.length,1);
  assert.equal(calls[0].env,environment,'the probe sees the explicit choice');
  let attempt=0;
  const failure=async answer=>{
   // A fresh worker each time: a probe that passed is reused, one that failed is asked again.
   try{await prepareNativeCodecEnvironment({worker:`/kernel/worker-${++attempt}`,environment,run:probed(answer)});}catch(error){return hostFailureMessage(error);}
   assert.fail('setup succeeded');
  };
  assert.match(await failure({code:1,stdout:'',stderr:abi}),/\(Error native_worker_native_codec_incompatible\)$/);
  assert.match(await failure({code:null,stdout:'',stderr:'',expired:true}),/\(Error native_worker_native_codec_unavailable\)$/);
  assert.match(await failure({code:1,stdout:'',stderr:'MD-DISPLAY: native stage native_codec_unavailable\n'}),/\(Error native_worker_native_codec_unavailable\)$/);
 }
});

test('MP-08/MP-10 a codec already found by the native worker avoids installation',async()=>{
 const environment={CHARIOX_BROWSER_DISPLAY_CODEC_ROOT:'/kernel/state/display-codecs'};
 const run=async(command,args)=>({code:args[0]==='--display-native-codec-probe'?0:1,stdout:'',stderr:''});
 assert.equal(await prepareNativeCodecEnvironment({worker:'/kernel/worker',environment,run}),environment);
});

test('MP-08/MP-10 setup failures reject clearly and can be retried',async()=>{
 let calls=0;
 const options={worker:'/kernel/worker',python:'python3',environment:{CHARIOX_BROWSER_DISPLAY_CODEC_ROOT:'/kernel/state/retry-codecs'},run:async(command,args)=>{
  calls++;
  return args[0]==='--display-native-codec-probe'?{code:1,stdout:'',stderr:'missing codec'}:{code:1,stdout:'',stderr:'download failed'};
 }};
 await assert.rejects(prepareNativeCodecEnvironment(options),/native browser display codec setup failed/);
 const afterFirst=calls;
 await assert.rejects(prepareNativeCodecEnvironment(options),/native browser display codec setup failed/);
 assert.equal(calls,afterFirst*2,'a failed setup is not cached as a permanently rejected promise');
});

// Row 497 review: a viewer stops asking for region video only when the kernel's codec library itself does not load
// (an FFmpeg or x264 ABI its build did not use); a timed-out probe or a failed OpenH264 download stays retryable.
test('Row 497 a codec library that does not load is refused as incompatible; other setup failures stay retryable',async()=>{
 const refusal=async run=>{
  try{await prepareNativeCodecEnvironment({worker:'/kernel/worker',python:'python3',environment:{CHARIOX_BROWSER_DISPLAY_CODEC_ROOT:'/kernel/state/abi-codecs'},run});}catch(error){return hostFailureMessage(error);}
  assert.fail('setup succeeded');
 };
 // Every permanent bundled-FFmpeg / opt-in-x264 refusal emits native_codec_incompatible, regardless of prose wording.
 for(const stderr of [
  'MD-DISPLAY: native codec unavailable: missing bundled release library /opt/chariox/lib/chariox/display-codecs/libavutil.so.59 (cannot open shared object file); reinstall the complete Chariox release\nMD-DISPLAY: native stage native_codec_incompatible\n',
  'MD-DISPLAY: native codec unavailable: bundled release libraries /opt/chariox/libavcodec.so.61 (62.0.0) and /opt/chariox/libavutil.so.59 (60.0.0) do not match compiled ABI 61/59\nMD-DISPLAY: native stage native_codec_incompatible\n',
  'MD-DISPLAY: native codec unavailable: bundled release libraries /opt/chariox/libavcodec.so.61 and /opt/chariox/libavutil.so.59 are missing required FFmpeg symbols; reinstall the complete Chariox release\nMD-DISPLAY: native stage native_codec_incompatible\n',
  'MD-DISPLAY: native codec unavailable: refused non-release codec libraries /usr/lib/libavcodec.so.61 and /usr/lib/libavutil.so.59 (expected under /opt/chariox)\nMD-DISPLAY: native stage native_codec_incompatible\n',
  'MD-DISPLAY: native codec unavailable: opt-in libx264 requires libx264.so.164 (not found)\nMD-DISPLAY: native stage native_codec_incompatible\n',
 ]){
  const incompatible=await refusal(async(command,args)=>args[0]==='--display-native-codec-probe'?{code:1,stdout:'',stderr}:assert.fail('nothing to download for a codec library that does not load'));
  assert.match(incompatible,/\(Error native_worker_native_codec_incompatible\)$/);
 }
 for(const run of [
  async()=>({code:null,stdout:'',stderr:'',expired:true}),
  async(command,args)=>args[0]==='--display-native-codec-probe'?{code:1,stdout:'',stderr:'MD-DISPLAY: native codec unavailable: missing OpenH264 ABI 8 library /opt/chariox/libopenh264.so.8 (not found)\nMD-DISPLAY: native stage native_codec_unavailable\n'}:{code:1,stdout:'',stderr:'download failed'},
 ]){
  const retryable=await refusal(run);
  assert.match(retryable,/\(Error native_worker_native_codec_unavailable\)$/);
 }
});

// Row 497 review: the kernel's probe answers 75 when its own codec load reaches its deadline, before this guard
// expires; that is a timeout, retryable on the next setup, and never a reason to download OpenH264.
test('Row 497 a probe that timed out (status 75) is retryable and never runs the installer',async()=>{
 const calls=[];
 const run=async(command,args)=>{
  calls.push(args[0]);
  if(args[0]!=='--display-native-codec-probe')assert.fail('the installer never runs after a timed-out probe');
  return {code:75,stdout:'',stderr:'MD-DISPLAY: native codec probe timed out: the codec library did not load within 15 s\n'};
 };
 const options={worker:'/kernel/worker',python:'python3',environment:{CHARIOX_BROWSER_DISPLAY_CODEC_ROOT:'/kernel/state/timed-out-codecs'},run};
 for(let attempt=1;attempt<=2;attempt++){
  try{await prepareNativeCodecEnvironment(options);assert.fail('setup succeeded');}
  catch(error){assert.match(hostFailureMessage(error),/\(Error native_worker_native_codec_unavailable\)$/);}
  assert.deepEqual(calls,Array(attempt).fill('--display-native-codec-probe'),'one probe per setup, nothing else');
 }
});

test('Row 1449: runCodecCommand strictly caps stdout/stderr at 16384 chars, handles ENOENT promptly, and enforces timeout',async()=>{
 const big=await runCodecCommand(process.execPath,['-e','process.stdout.write("a".repeat(200000));process.stderr.write("b".repeat(200000));'],process.env,5000);
 assert.equal(big.code,0);
 assert.equal(big.stdout.length,16_384,'stdout must be strictly capped at 16384 chars');
 assert.equal(big.stderr.length,16_384,'stderr must be strictly capped at 16384 chars');

 const missing=await runCodecCommand('/nonexistent/chariox-codec-worker-probe',[],process.env,5000);
 assert.equal(missing.code,null);
 assert.equal(missing.error?.code,'ENOENT');
 assert.equal(missing.expired,false);

 const timedOut=await runCodecCommand(process.execPath,['-e','setTimeout(()=>{},10000)'],process.env,80);
 assert.equal(timedOut.expired,true);
});

test('Row 1572: slow OpenH264 download keeps running in background past waitMs without blocking or duplicating install',async()=>{
 let finishInstall;
 const installHeld=new Promise(resolve=>{finishInstall=resolve;});
 const calls=[],environment={CHARIOX_BROWSER_DISPLAY_CODEC_ROOT:'/kernel/state/row1572-bg-codecs'};
 const run=async(command,args,env)=>{
  calls.push(args[0]);
  if(args[0]==='--display-native-codec-probe')return {code:env.CHARIOX_BROWSER_DISPLAY_OPENH264?0:1,stdout:'',stderr:env.CHARIOX_BROWSER_DISPLAY_OPENH264?'':'MD-DISPLAY: native stage native_codec_unavailable\n'};
  await installHeld;
  return {code:0,stdout:'/kernel/state/row1572-bg-codecs/libopenh264.so.8\n',stderr:''};
 };
 const options={worker:'/kernel/row1572-worker',python:'python3',environment,run,waitMs:40};
 const startedAt=Date.now();
 const err=await prepareNativeCodecEnvironment(options).then(()=>null,error=>error);
 const elapsed=Date.now()-startedAt;
 assert.ok(err,'in-flight download past waitMs must return promptly instead of blocking the first Browser window');
 assert.equal(err.nativeStage,'native_codec_unavailable');
 assert.equal(err.codecLoading,true);
 assert.ok(elapsed<250,`expected bounded return near waitMs, took ${elapsed}ms`);

 // A second request while the download is still running shares the same background install and also returns promptly.
 const err2=await prepareNativeCodecEnvironment(options).then(()=>null,error=>error);
 assert.equal(err2?.codecLoading,true);

 // Once the single background download finishes, the next call succeeds immediately without running the installer again.
 finishInstall();
 await new Promise(resolve=>setTimeout(resolve,20));
 const ready=await prepareNativeCodecEnvironment(options);
 assert.equal(ready.CHARIOX_BROWSER_DISPLAY_OPENH264,'/kernel/state/row1572-bg-codecs/libopenh264.so.8');
 assert.equal(calls.filter(arg=>path.basename(arg)==='install-display-codec.py').length,1,'install-display-codec.py must run only once');
});

test('Row 1572: warmNativeCodecEnvironment preloads OpenH264 in the background and swallows failures for retry',async()=>{
 let resolveInstall,failOnce=true;
 const installReady=new Promise(resolve=>{resolveInstall=resolve;});
 const calls=[],environment={CHARIOX_BROWSER_DISPLAY_CODEC_ROOT:'/kernel/state/row1572-warm-codecs'};
 const run=async(command,args,env)=>{
  calls.push(args[0]);
  if(args[0]==='--display-native-codec-probe')return {code:env.CHARIOX_BROWSER_DISPLAY_OPENH264?0:1,stdout:'',stderr:env.CHARIOX_BROWSER_DISPLAY_OPENH264?'':'MD-DISPLAY: native stage native_codec_unavailable\n'};
  if(failOnce){failOnce=false;return {code:1,stdout:'',stderr:'transient network error'};}
  await installReady;
  return {code:0,stdout:'/kernel/state/row1572-warm-codecs/libopenh264.so.8\n',stderr:''};
 };
 const options={worker:'/kernel/row1572-warm-worker',python:'python3',environment,run};
 // First background warm fails transiently without throwing an unhandled rejection and clears cache for retry.
 warmNativeCodecEnvironment(options);
 await new Promise(resolve=>setTimeout(resolve,20));
 // Second background warm starts the install and resolves once ready so the first window gets 0ms wait.
 warmNativeCodecEnvironment(options);
 resolveInstall();
 await new Promise(resolve=>setTimeout(resolve,20));
 const result=await prepareNativeCodecEnvironment({...options,waitMs:20});
 assert.equal(result.CHARIOX_BROWSER_DISPLAY_OPENH264,'/kernel/state/row1572-warm-codecs/libopenh264.so.8');
 assert.equal(calls.filter(arg=>path.basename(arg)==='install-display-codec.py').length,2);
});
