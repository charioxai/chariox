// Row 1363: a film's picture is written once, by the X server, into the memory the phone's screen shows.
import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp,rm} from 'node:fs/promises';
import {spawnSync} from 'node:child_process';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {OwnedDisplay} from '../kernel/slice-linux-docker/docker/kernel-browser-owned-display.mjs';

test('Row 1363 the X server writes a film picture straight into the shown memory',{
 skip:process.platform!=='linux'||!process.env.CHARIOX_NATIVE_DISPLAY_INCLUDE||!process.env.CHARIOX_NATIVE_DISPLAY_LIB,
},async()=>{
 const root=await mkdtemp(path.join(tmpdir(),'chariox-capture-film-'));
 const display=new OwnedDisplay(root),binary=path.join(root,'capture-film');
 const source=fileURLToPath(new URL('../kernel/src/display_native/capture.c',import.meta.url));
 const probe=fileURLToPath(new URL('../kernel/src/display_native/capture-film.test.c',import.meta.url));
 const paths=(key,flag)=>process.env[key].split(path.delimiter).flatMap(p=>[flag,p]);
 try{
  const compile=spawnSync(process.env.CC||'cc',['-O2',...paths('CHARIOX_NATIVE_DISPLAY_INCLUDE','-I'),...paths('CHARIOX_NATIVE_DISPLAY_LIB','-L'),'-DCAPTURE_SOURCE="'+source+'"',probe,'-o',binary,'-lX11','-lXext','-lXdamage','-lXcomposite','-lXtst'],{encoding:'utf8'});
  assert.equal(compile.status,0,compile.stderr||compile.error?.message);
  const environment=await display.start();
  const run=spawnSync(binary,[],{encoding:'utf8',env:{...process.env,...environment},timeout:10000});
  assert.equal(run.status,0,run.stderr||run.error?.message);
  assert.match(run.stdout,/Row 1363 film picture in one copy PASS/);
  // The worker says once a film which way its pictures take, so a measurement shows it.
  assert.deepEqual(run.stderr.match(/film pictures .*/g),['once','once','copied','once'].map(way=>way==='once'?
   'film pictures are written once, by the X server':'film pictures are copied: the memory cannot be passed on'));
 }finally{await display.close();await rm(root,{recursive:true,force:true})}
});
