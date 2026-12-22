// MP-08/MP-10: Browser density cannot change the shared physical page transform.
import test from 'node:test';
import assert from 'node:assert/strict';
import {boundedPage,displayDeviceMetrics,pageBound,videoFits} from './kernel-browser-geometry.mjs';
for(const dpr of [1,2])test(`MP-10 Browser DPR${dpr} preserves the native page transform`,()=>{
  assert.deepEqual(displayDeviceMetrics(1280,800,dpr),{width:1280,height:800,deviceScaleFactor:dpr,scale:1,mobile:false});
});
test('MD-DISPLAY boundedPage and videoFits reject non-positive, fractional, or non-finite dimensions',()=>{
  for(const [w,h,b] of [[0,800,pageBound.headed],[-10,800,pageBound.headed],[NaN,800,pageBound.headed],[800,600,null],[800,600,{side:0,area:100}]]){
    assert.throws(()=>boundedPage(w,h,b),/invalid page bounds/);
  }
  assert.equal(videoFits(1280,800),true);
  assert.equal(videoFits(1280.5,800),false);
  assert.equal(videoFits(NaN,800),false);
});
