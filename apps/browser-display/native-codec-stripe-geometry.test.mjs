// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: decode production packets independently; flat source
// pixels must not acquire dark horizontal seams at internal stripe crops.
import {execFileSync} from 'node:child_process';
import {existsSync,mkdtempSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
const source=fileURLToPath(new URL('../kernel/src/display_native/',import.meta.url));
const includes=(process.env.CHARIOX_NATIVE_DISPLAY_INCLUDE??'').split(':').filter(Boolean).flatMap(p=>['-I',p]);
const libraries=(process.env.CHARIOX_NATIVE_DISPLAY_LIB??'').split(':').filter(Boolean).flatMap(p=>['-L',p]);
const root=mkdtempSync(join(tmpdir(),'chariox-stripe-geometry-'));
const compiler=process.env.CC??'cc';
const cc=(...args)=>execFileSync(compiler,['-O2',...args],{stdio:'inherit'});
function resolveCodecDir() {
 if(process.env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR) return process.env.CHARIOX_BROWSER_DISPLAY_CODEC_DIR;
 const candidates=[];
 try {
  const multiarch=execFileSync(compiler,['-print-multiarch'],{encoding:'utf8'}).trim();
  if(multiarch) candidates.push(`/usr/lib/${multiarch}`);
 } catch {}
 candidates.push('/usr/lib/x86_64-linux-gnu','/usr/lib/aarch64-linux-gnu','/usr/lib64','/usr/lib');
 return candidates.find(dir=>existsSync(join(dir,'libdrm.so.2'))&&existsSync(join(dir,'libva.so.2')));
}
function resolveOpenh264(codecDir) {
 const explicit=process.env.CHARIOX_BROWSER_DISPLAY_OPENH264;
 if(explicit) return existsSync(explicit)?explicit:null;
 if(codecDir&&existsSync(join(codecDir,'libopenh264.so.8'))) return join(codecDir,'libopenh264.so.8');
 return null;
}
try {
 const codecDir=resolveCodecDir();
 const openh264=resolveOpenh264(codecDir);
 if(!openh264) {
  throw new Error('Missing OpenH264 ABI 8 library (libopenh264.so.8); run `python3 apps/kernel/slice-linux-docker/docker/install-display-codec.py --root <dir>` and set CHARIOX_BROWSER_DISPLAY_OPENH264=<dir>/libopenh264.so.8.');
 }
 cc(...includes,'-c',join(source,'codec.c'),'-o',join(root,'codec.o'));
 cc('-c',join(source,'openh264.c'),'-o',join(root,'openh264.o'));
 cc(...includes,fileURLToPath(new URL('./native-codec-stripe-geometry.c',import.meta.url)),join(root,'codec.o'),join(root,'openh264.o'),...libraries,'-Wl,-Bstatic','-lyuv','-Wl,-Bdynamic','-ldl','-lpthread','-lm','-o',join(root,'regression'));
 const env={...process.env,CHARIOX_BROWSER_DISPLAY_SOFTWARE:'1',...(codecDir?{CHARIOX_BROWSER_DISPLAY_CODEC_DIR:codecDir}:{})};delete env.CHARIOX_BROWSER_DISPLAY_SOFTWARE_ENCODER;
 for(const height of [800,1600]) {
  execFileSync(join(root,'regression'),[String(height),root],{stdio:'inherit',env});
  execFileSync(process.env.CHARIOX_BROWSER_DISPLAY_PYTHON??'python3',['-c',
   `import av,sys,numpy as np
from pathlib import Path
for file in sorted(Path(sys.argv[1]).glob(sys.argv[2]+'-row*.h264')):
 image=next(av.open(str(file),format='h264').decode(video=0)).to_ndarray(format='rgb24')
 middle=image[image.shape[0]//2].astype('int16')
 delta=max(float(np.abs(image[-k].astype('int16')-middle).mean()) for k in range(1,5))
 print('MP-08/MP-10/MP-11 independent internal stripe seam',file.name,delta,flush=True)
 assert delta<=1,'MP-08: native encoder padding darkened a flat stripe edge'
`,root,String(height)],{stdio:'inherit'});
 }
} finally {rmSync(root,{recursive:true,force:true})}
