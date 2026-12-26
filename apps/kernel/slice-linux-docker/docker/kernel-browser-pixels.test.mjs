// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MD-5: inspect decoded pixels, not a success string from the capture helper.
import test from "node:test";
import assert from "node:assert/strict";
import { inflateSync, deflateSync, crc32 } from "node:zlib";
import { randomBytes } from "node:crypto";
import { MAX_BROWSER_ARTIFACT_BYTES } from "./browser-controller-artifacts.mjs";
import { decodePng, encodePng, maskPng, captureProtectedPage, cropProtectedPng, wholeFrameMask, withoutLayers } from "./kernel-browser-pixels.mjs";

function decoded(data) {
  const png = Buffer.from(data, "base64"), parts = [];
  const width = png.readUInt32BE(16), height = png.readUInt32BE(20);
  for (let i = 8; i < png.length;) {
    const length = png.readUInt32BE(i);
    if (png.toString("ascii", i + 4, i + 8) === "IDAT") parts.push(png.subarray(i + 8, i + 8 + length));
    i += length + 12;
  }
  const rows = inflateSync(Buffer.concat(parts));
  const pixel = (x, y) => [...rows.subarray(y * (width * 4 + 1) + 1 + x * 4, y * (width * 4 + 1) + 1 + x * 4 + 4)];
  return { width, height, pixel };
}
test("MD-5: trusted mask replaces pixels while keeping unrelated pixels", () => {
  const pixels = Buffer.alloc(20 * 20 * 4, 255);
  const original = encodePng(20, 20, pixels);
  const masked = decoded(maskPng(original, [[8, 8, 2, 2]]));
  assert.deepEqual(masked.pixel(8, 8), [0, 0, 0, 255]);
  assert.deepEqual(masked.pixel(4, 4), [0, 0, 0, 255]); // padding
  assert.deepEqual(masked.pixel(0, 0), [255, 255, 255, 255]);
  assert.deepEqual(decoded(original).pixel(8, 8), [255, 255, 255, 255]);
  assert.throws(() => maskPng(original.slice(0, -12), []), /frame/);
});
test("MP-11: registration alone leaves every pixel visible; failed target lookup refuses capture", async () => {
  let captures=0;
  assert.equal(await captureProtectedPage({}, {}, ['synthetic-only-secret'], [], async()=>{captures++;return 'ordinary';}), 'ordinary');
  await assert.rejects(captureProtectedPage({}, {target_id:'target'}, ['synthetic-only-secret'], [{target_id:'target'}], async()=>{captures++;return 'raw';}), /capture unavailable/);
  assert.equal(captures,1);
});

test('MP-08/MP-11: negotiated controller bounds admit exact images and reject mismatches', () => {
  const bounds={width:1920,height:1080};
  const png=encodePng(bounds.width,bounds.height,Buffer.alloc(bounds.width*bounds.height*4,255));
  assert.throws(()=>decodePng(encodePng(3842,1080,Buffer.alloc(3842*1080*4,255))),/frame format/,'display defaults remain bounded');
  const frame=decodePng(maskPng(png,[[100,100,20,20]],1,bounds),1,bounds);
  assert.deepEqual([...frame.pixels.subarray((110*frame.width+110)*4,(110*frame.width+110)*4+4)],[0,0,0,255]);
  assert.throws(()=>maskPng(png,[],1,{width:1921,height:1080}),/frame/);
  assert.throws(()=>decodePng(png,1,{width:1920,height:1079}),/frame/);
  for(const width of [0,-1,NaN,Infinity,1.5])assert.throws(()=>decodePng(png,1,{width,height:1080}),/frame/);
});

test('MP-08/MP-11: controller byte bounds preserve host limits and bounded inflation', () => {
  const viewport={width:1800,height:1000,maxBytes:MAX_BROWSER_ARTIFACT_BYTES};
  const pixels=randomBytes(viewport.width*viewport.height*4);
  const png=encodePng(viewport.width,viewport.height,pixels);
  const size=Buffer.from(png,'base64').length;
  assert(size>4*1024*1024&&size<MAX_BROWSER_ARTIFACT_BYTES);
  assert.throws(()=>decodePng(png,2),/unsupported frame/,'host-display byte cap stays 4 MiB');
  assert.throws(()=>decodePng(png,1,{width:viewport.width,height:viewport.height}),/unsupported frame/);
  assert.deepEqual(decodePng(png,1,viewport).pixels,pixels);
  assert.equal(decodePng(maskPng(png,[],1,viewport),1,viewport).width,viewport.width);
  assert.throws(()=>decodePng(png,1,{...viewport,maxBytes:size-1}),/unsupported frame/);
  for(const maxBytes of [0,-1,NaN,Infinity,1.5])assert.throws(()=>decodePng(png,1,{...viewport,maxBytes}),/frame/);
  const oversized=encodePng(1800,1200,randomBytes(1800*1200*4));
  assert(Buffer.from(oversized,'base64').length>MAX_BROWSER_ARTIFACT_BYTES);
  assert.throws(()=>decodePng(oversized,1,{...viewport,height:1200}),/unsupported frame/);
  const header=Buffer.alloc(13);header.writeUInt32BE(1);header.writeUInt32BE(1,4);header[8]=8;header[9]=6;
  const chunk=(type,body)=>{const bytes=Buffer.concat([Buffer.from(type),body]),result=Buffer.alloc(body.length+12);result.writeUInt32BE(body.length);bytes.copy(result,4);result.writeUInt32BE(crc32(bytes),result.length-4);return result;};
  const bomb=Buffer.concat([Buffer.from([137,80,78,71,13,10,26,10]),chunk('IHDR',header),chunk('IDAT',deflateSync(Buffer.alloc(1024))),chunk('IEND',Buffer.alloc(0))]);
  assert.throws(()=>decodePng(bomb.toString('base64'),1,{width:1,height:1,maxBytes:MAX_BROWSER_ARTIFACT_BYTES}),/larger than/,'inflation remains bound to exact dimensions');
});

// MD-DISPLAY-02/04: arbitrary RGB/RGBA rows exercise every PNG predictor,
// including first-row and left-edge rules; expected pixels are independent.
test("MD-DISPLAY optimized PNG filters preserve all pixels and reject corruption", () => {
  const chunk = (type, body) => {
    const bytes = Buffer.concat([Buffer.from(type), body]), result = Buffer.alloc(body.length + 12);
    result.writeUInt32BE(body.length); bytes.copy(result, 4); result.writeUInt32BE(crc32(bytes), result.length - 4); return result;
  };
  const paeth = (a,b,c) => { const p=a+b-c, ds=[Math.abs(p-a),Math.abs(p-b),Math.abs(p-c)]; return [a,b,c][ds.indexOf(Math.min(...ds))]; };
  for (const channels of [3,4]) for (const filter of [0,1,2,3,4]) {
    const width=17,height=5,stride=width*channels, raw=Buffer.from(Array.from({length:stride*height},(_,i)=>(i*71+i%13)&255)), rows=Buffer.alloc((stride+1)*height);
    for(let y=0;y<height;y++) {
      rows[y*(stride+1)]=filter;
      for(let x=0;x<stride;x++) {
        const i=y*stride+x,a=x>=channels?raw[i-channels]:0,b=y?raw[i-stride]:0,c=y&&x>=channels?raw[i-stride-channels]:0;
        const predict=[0,a,b,Math.floor((a+b)/2),paeth(a,b,c)][filter];rows[y*(stride+1)+1+x]=(raw[i]-predict)&255;
      }
    }
    const header=Buffer.alloc(13);header.writeUInt32BE(width);header.writeUInt32BE(height,4);header[8]=8;header[9]=channels===3?2:6;
    const png=Buffer.concat([Buffer.from([137,80,78,71,13,10,26,10]),chunk('IHDR',header),chunk('IDAT',deflateSync(rows)),chunk('IEND',Buffer.alloc(0))]);
    const decoded=decodePng(png.toString('base64'));
    for(let p=0;p<width*height;p++) assert.deepEqual([...decoded.pixels.subarray(p*4,p*4+4)],[raw[p*channels],raw[p*channels+1],raw[p*channels+2],channels===4?raw[p*channels+3]:255]);
    png[33]^=1;assert.throws(()=>decodePng(png.toString('base64')),/corrupt|frame/);
  }
});

// MP-08/MP-10/MP-11: indexed PNGs decode exactly or not at all.
test('MP-11 indexed PNG decoding rejects out-of-palette indices, transparency and a missing palette', async () => {
  const { deflateSync, crc32 } = await import('node:zlib');
  const chunk = (type, data) => { const body = Buffer.concat([Buffer.from(type), data]), out = Buffer.alloc(body.length + 8); out.writeUInt32BE(data.length); body.copy(out, 4); out.writeUInt32BE(crc32(body), out.length - 4); return out; };
  const header = Buffer.alloc(13); header.writeUInt32BE(2); header.writeUInt32BE(1, 4); header[8] = 8; header[9] = 3;
  const png = (...chunks) => Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', header), ...chunks, chunk('IEND', Buffer.alloc(0))]).toString('base64');
  const data = indices => chunk('IDAT', deflateSync(Buffer.from([0, ...indices])));
  const palette = chunk('PLTE', Buffer.from([1, 2, 3, 4, 5, 6]));
  assert.deepEqual([...decodePng(png(palette, data([1, 0]))).pixels], [4, 5, 6, 255, 1, 2, 3, 255]);
  assert.throws(() => decodePng(png(palette, data([2, 0]))), /palette index/);
  assert.throws(() => decodePng(png(palette, chunk('tRNS', Buffer.from([0])), data([0, 0]))), /unsupported frame format/);
  assert.throws(() => decodePng(png(data([0, 0]))), /chunk order/);
});

// #1073 P1: a live resize admits pages up to 1920x1080 CSS; their rasters must decode at the Tab's density.
test('MP-08/MP-11: a resized page raster above the canonical size decodes at DPR1 and DPR2, bounded by the resize limit', () => {
  for(const [scale,width,height] of [[1,1440,900],[1,1920,1080],[1,3840,2400],[1,1600,3840],[2,2880,1800],[2,3840,2160],[2,7680,4800]]){
    const png=encodePng(width,height,Buffer.alloc(width*height*4,255));
    const frame=decodePng(png,scale);
    assert.deepEqual([frame.width,frame.height],[width,height],`DPR${scale} ${width}x${height}`);
    const crop=cropProtectedPng(png,{x:0,y:0,width:width/scale-2,height:height/scale,scale:1},scale);
    assert.deepEqual([crop.width,crop.height],[width-2*scale,height],'the protected crop of a resized page');
  }
  for(const [scale,width,height] of [[1,3842,1080],[1,1080,3842],[1,3840,2402],[2,7682,2160]])
    assert.throws(()=>decodePng(encodePng(width,height,Buffer.alloc(width*height*4,255)),scale),/frame format/,`DPR${scale} ${width}x${height} beyond the resize limit`);
});

test('MP-08/MP-11: cropProtectedPng uses actual PNG dimensions on resized viewports and validates PNG headers', () => {
  const width = 1440, height = 900;
  const pixels = Buffer.alloc(width * height * 4, 255);
  // Paint a distinct marker pixel at (120, 70) so we can verify exact crop origin (100, 50).
  const marker = (70 * width + 120) * 4;
  pixels[marker] = 17; pixels[marker + 1] = 29; pixels[marker + 2] = 43; pixels[marker + 3] = 255;
  const resized = encodePng(width, height, pixels);

  // 1280x800 sub-region of a 1440x900 resized tab must crop from (100, 50), never return the uncropped 1440x900 PNG.
  const sub = cropProtectedPng(resized, { x: 100, y: 50, width: 1280, height: 800, scale: 1 }, 1);
  assert.deepEqual([sub.width, sub.height], [1280, 800]);
  const decodedSub = decodePng(sub.data_base64, 1);
  assert.deepEqual([decodedSub.width, decodedSub.height], [1280, 800]);
  assert.deepEqual([...decodedSub.pixels.subarray((20 * 1280 + 20) * 4, (20 * 1280 + 20) * 4 + 4)], [17, 29, 43, 255]);

  // Scaled 1280x800 sub-region of a 1440x900 resized tab must also preserve (100, 50) origin instead of clamping to (0, 0).
  const scaledSub = cropProtectedPng(resized, { x: 100, y: 50, width: 1280, height: 800, scale: 0.5 }, 1);
  assert.deepEqual([scaledSub.width, scaledSub.height], [640, 400]);
  const decodedScaled = decodePng(scaledSub.data_base64, 1);
  assert.deepEqual([...decodedScaled.pixels.subarray((10 * 640 + 10) * 4, (10 * 640 + 10) * 4 + 4)], [17, 29, 43, 255]);

  // Full-viewport scrolled thumbnail of a 1440x900 resized tab must treat the resized dimensions as full-frame.
  const thumb = cropProtectedPng(resized, { x: 400, y: 800, width: 1440, height: 900, scale: 1 / 8 }, 1);
  assert.deepEqual([thumb.width, thumb.height], [180, 113]);

  // Full-frame unscaled clip of a 1440x900 resized tab keeps the decode-free fast path.
  const full = cropProtectedPng(resized, { x: 0, y: 0, width: 1440, height: 900, scale: 1 }, 1);
  assert.equal(full.data_base64, resized);
  assert.deepEqual([full.width, full.height], [1440, 900]);

  // Truncated or non-PNG inputs on the fast path must fail explicitly rather than reading arbitrary bytes.
  assert.throws(() => cropProtectedPng(Buffer.from('not-a-png-at-all-0123456789').toString('base64'), null, 1), /unsupported frame/);
  assert.throws(() => cropProtectedPng('AAAA', null, 1), /unsupported frame/);
  assert.throws(() => cropProtectedPng(resized, null, 0), /bounds/);
});

test("Row 1449: withoutLayers takes see-through layers out of a picture, the topmost first, and keeps its alpha", () => {
  const layers = [[20, 20, 19, 0.3], [255, 0, 0, 0.5]], own = [200, 90, 10], over = layers.reduce((colour, [r, g, b, a]) => colour.map((v, i) => v * (1 - a) + [r, g, b][i] * a), own);
  const picture = { width: 1, height: 1, pixels: Buffer.from([...over.map(Math.round), 128]) }, below = withoutLayers(picture, layers);
  assert(own.every((v, i) => Math.abs(below.pixels[i] - v) <= 2), `${[...below.pixels]}`);
  assert.equal(below.pixels[3], 128);
  assert.deepEqual([...picture.pixels.subarray(0, 3)], over.map(Math.round), "the picture itself stays as it is");
});

test("Row 1106: withoutLayers unblends translucent CSS linear-gradient overlays with DPR placement and scrolled crop offsets", () => {
  // Matches ubuntu.com .p-hero__tint: linear-gradient(340deg, rgba(233, 84, 32, 0.64) 27%, rgba(233, 84, 32, 0) 74%)
  const width = 100, height = 60, scale = 2, originX = 10, originY = 25;
  const lx = 0, ly = 0, lw = 200, lh = 120;
  const rad = 340 * Math.PI / 180, dx = Math.sin(rad), dy = -Math.cos(rad);
  const length = Math.abs(lw * dx) + Math.abs(lh * dy);
  const cx = lx + lw / 2, cy = ly + lh / 2;
  const own = [92, 35, 49];
  const gradientLayer = {
    kind: "linear",
    box: [lx, ly, lw, lh],
    dx, dy, length,
    stops: [[233, 84, 32, 0.64, 0.27], [233, 84, 32, 0, 0.74]],
  };
  const solidLayer = [10, 20, 30, 0.2];
  const pixels = Buffer.alloc(width * height * 4);
  for (let py = 0; py < height; py++) {
    for (let px = 0; px < width; px++) {
      const vx = originX + (px + 0.5) / scale, vy = originY + (py + 0.5) / scale;
      const t = ((vx - cx) * dx + (vy - cy) * dy + length / 2) / length;
      const frac = Math.max(0, Math.min(1, (t - 0.27) / (0.74 - 0.27)));
      const a = 0.64 * (1 - frac);
      // Composite solidLayer first (below), then gradientLayer on top (above)
      const afterSolid = own.map((v, c) => v * (1 - solidLayer[3]) + solidLayer[c] * solidLayer[3]);
      const finalRgb = afterSolid.map((v, c) => Math.round(v * (1 - a) + [233, 84, 32][c] * a));
      const idx = (py * width + px) * 4;
      pixels[idx] = finalRgb[0]; pixels[idx + 1] = finalRgb[1]; pixels[idx + 2] = finalRgb[2]; pixels[idx + 3] = 255;
    }
  }
  const below = withoutLayers({ width, height, pixels }, [solidLayer, gradientLayer], { originX, originY, scale });
  let maxErr = 0;
  for (let i = 0; i < below.pixels.length; i += 4) {
    for (let c = 0; c < 3; c++) maxErr = Math.max(maxErr, Math.abs(below.pixels[i + c] - own[c]));
    assert.equal(below.pixels[i + 3], 255);
  }
  assert(maxErr <= 3, `expected unblended pixels within 3 of [${own}], got maxErr=${maxErr}`);
});
