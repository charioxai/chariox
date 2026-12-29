// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 supplementary bounds; real FontFace lifecycle is browser-tested.
import test from 'node:test';
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import vm from 'node:vm';
import {nativeFontRequirements, nativeAbsentFonts} from './kernel-browser-mirror2-fonts.mjs';
import {BrowserPageFonts, scriptFontsBinding, scriptFontsLossySlot, scriptFontsCss} from './browser-page-fonts.mjs';
import {installScriptFontRecorder} from './browser-page-font-recorder.mjs';
const hash=value=>createHash('sha256').update(value).digest('hex');
const document=(faces,status='loaded')=>({fonts:Object.assign(new Set(faces),{status})});
const face=(descriptor,status='loaded')=>({descriptor,status});
const required=doc=>nativeFontRequirements(doc,font=>font.descriptor,hash);
test('MP-08/MP-10/MP-11 only loaded native faces are requirements; duplicate descriptors stay bounded',()=>{
 assert.deepEqual(required(document([face('used'),face('unused','unloaded'),face('failed','error'),face('used')])),[hash('used')]);
 assert.equal(required(document([face('used')],'loading')),null);
});
test('MP-11 an incomplete oversized native font requirement set never becomes a ready empty certificate',()=>{
 const faces=Array.from({length:129},(_,i)=>face(String(i)));
 assert.equal(required(document(faces)),null);
 assert.equal(required(document(faces.slice(0,128))).length,128);
 assert.equal(required(document(Array.from({length:4097},()=>face('same')))),null);
 assert.equal(required(document([face('x'.repeat(4097))])),null);
});

test('CSS.registerProperty registrations serialize as sanitized @property rules alongside @font-face',()=>{
 const css=scriptFontsCss(
  [{family:'Demo',src:'url(https://example.test/a.woff2)',base:'https://example.test/'}],
  [
   {name:'--topnavUnit--',syntax:'<length>',inherits:true,initialValue:'1px'},
   {name:'--tw-ring',syntax:'*',inherits:false},
   {name:'--empty-init',syntax:'*',inherits:false,initialValue:''},
   // Malformed / injection attempts must be dropped cleanly
   {name:'not-dashed',syntax:'*',inherits:true},
   {name:'--bad;name',syntax:'*',inherits:true},
   {name:'--bad-inherits',syntax:'*',inherits:'yes'},
   {name:'--bad-init-brace',syntax:'<length>',inherits:true,initialValue:'1px} body{color:red'},
   {name:'--bad-init-semi',syntax:'<length>',inherits:true,initialValue:'1px;behavior:url(x)'},
   {name:'--bad-init-escape',syntax:'<length>',inherits:true,initialValue:'u\\72l(https://evil.test/x)'},
   {name:'--bad-init-expr',syntax:'*',inherits:false,initialValue:'expression(alert(1))'},
   {name:'--bad-init-quote',syntax:'*',inherits:false,initialValue:'"unclosed'},
   {name:'--bad-init-paren',syntax:'<length>',inherits:true,initialValue:'calc(10px'},
  ]
 );
 assert.match(css,/@font-face\{font-family:"Demo";src:url\("https:\/\/example\.test\/a\.woff2"\)\}/);
 assert.match(css,/@property --topnavUnit--\{syntax:"<length>";inherits:true;initial-value:1px\}/);
 assert.match(css,/@property --tw-ring\{syntax:"\*";inherits:false\}/);
 assert.match(css,/@property --empty-init\{syntax:"\*";inherits:false\}/);
 assert.doesNotMatch(css,/not-dashed|--bad/);
});

test('BrowserPageFonts records CSS.registerProperty payloads per main-frame context and clears on navigation',()=>{
 const store=new BrowserPageFonts({targetsBySession:new Map([['s1','t1']])});
 store.observe({sessionId:'s1',method:'Runtime.executionContextCreated',params:{context:{id:7,auxData:{isDefault:true,frameId:'t1'}}}});
 store.observe({
  sessionId:'s1',
  method:'Runtime.bindingCalled',
  params:{
   name:scriptFontsBinding,
   executionContextId:7,
   payload:JSON.stringify({faces:[],properties:[{name:'--topnavUnit--',syntax:'<length>',inherits:true,initialValue:'1px'}]})
  }
 });
 const first=store.of('t1');
 assert.ok(first && first.serial>0);
 assert.equal(first.css,'@property --topnavUnit--{syntax:"<length>";inherits:true;initial-value:1px}');
 // Legacy array payload remains supported
 store.observe({
  sessionId:'s1',
  method:'Runtime.bindingCalled',
  params:{name:scriptFontsBinding,executionContextId:7,payload:JSON.stringify([])}
 });
 assert.equal(store.of('t1')?.css,'');
 store.observe({sessionId:'s1',method:'Runtime.executionContextDestroyed',params:{executionContextId:7}});
 assert.equal(store.of('t1')?.css,'');
});

test('installScriptFontRecorder records valid CSS.registerProperty calls while preserving native shape and errors',async()=>{
 const reports=[];
 const registered=new Set();
 const fontSet=new Set();
 class FakeFontFace{
  constructor(family,src){this.family=family;this._src=src;}
 }
 const sandbox={
  [scriptFontsBinding]:payload=>reports.push(JSON.parse(payload)),
  FontFace:FakeFontFace,
  document:{fonts:fontSet,baseURI:'https://archive.org/'},
  CSS:{
   registerProperty(def){
    if(!def||typeof def.name!=='string'||!def.name.startsWith('--')) throw new SyntaxError('invalid name');
    if(registered.has(def.name)) throw new Error('InvalidModificationError');
    registered.add(def.name);
   }
  },
  btoa:s=>Buffer.from(s,'binary').toString('base64'),
  queueMicrotask:fn=>Promise.resolve().then(fn),
 };
 const ctx=vm.createContext(sandbox);
 vm.runInContext(`(${installScriptFontRecorder})(${JSON.stringify(scriptFontsBinding)})`,ctx);
 assert.equal(vm.runInContext('CSS.registerProperty.name',ctx),'registerProperty');
 assert.equal(vm.runInContext('CSS.registerProperty.length',ctx),1);
 assert.equal(vm.runInContext('Function.prototype.toString.call(CSS.registerProperty)',ctx),'function registerProperty() { [native code] }');
 assert.equal(vm.runInContext(`typeof globalThis[${JSON.stringify(scriptFontsBinding)}]`,ctx),'undefined');
 // Invalid call throws natively and does not record
 assert.throws(()=>vm.runInContext('CSS.registerProperty({name:"bad",inherits:true})',ctx),/invalid name/);
 // Valid bound + unbound calls record; duplicate throws natively and does not duplicate
 vm.runInContext('CSS.registerProperty({name:"--topnavUnit--",syntax:"<length>",inherits:true,initialValue:"1px"})',ctx);
 vm.runInContext('const reg=CSS.registerProperty; reg({name:"--tw-flag",inherits:false})',ctx);
 assert.throws(()=>vm.runInContext('CSS.registerProperty({name:"--topnavUnit--",syntax:"<length>",inherits:true,initialValue:"2px"})',ctx),/InvalidModificationError/);
 await new Promise(r=>setTimeout(r,20));
 assert.equal(reports.length,1);
 assert.deepEqual(reports[0],{
  faces:[],
  properties:[
   {name:'--topnavUnit--',syntax:'<length>',inherits:true,initialValue:'1px'},
   {name:'--tw-flag',syntax:'*',inherits:false},
  ]
 });
 // Adding a FontFace later reports both faces and registered properties together
 vm.runInContext('document.fonts.add(new FontFace("Custom","url(https://archive.org/f.woff2)"))',ctx);
 await new Promise(r=>setTimeout(r,20));
 assert.equal(reports.length,2);
 assert.equal(reports[1].faces.length,1);
 assert.equal(reports[1].faces[0].family,'Custom');
 assert.equal(reports[1].properties.length,2);
});

test('Row 1449: scriptFontsCss serializes font-variation-settings and font-variant descriptors',()=>{
 const css=scriptFontsCss([{
  family:'InterVar',
  src:'url(/inter.woff2) format("woff2") tech(variations)',
  base:'https://example.test/',
  variationSettings:'"wght" 600, "opsz" 14',
  variant:'small-caps',
 }]);
 assert.match(css,/font-variation-settings:"wght" 600, "opsz" 14/);
 assert.match(css,/font-variant:small-caps/);
});

test('nativeAbsentFonts scans open shadow roots, skips non-text tags, and caches baseline monospace/serif widths',()=>{
 let gcsCalls=0, measureCalls=0;
 const shadowP={localName:'p',fontFamily:'"MissingShadowA", "MissingShadowB", sans-serif'};
 const host={localName:'my-card',fontFamily:'sans-serif',shadowRoot:{querySelectorAll:()=>[shadowP]}};
 const lightEls=[
  {localName:'head',fontFamily:'sans-serif'},
  {localName:'style',fontFamily:'sans-serif'},
  ...Array.from({length:50},()=>({localName:'path',fontFamily:'sans-serif'})),
  {localName:'body',fontFamily:'sans-serif'},
  host,
 ];
 const fakeCtx={
  font:'',
  measureText(){
   measureCalls++;
   if(this.font.includes('monospace')) return {width:100};
   if(this.font.includes('serif')) return {width:110};
   return {width:100};
  }
 };
 const fakeRoot={
  fonts:new Set(),
  defaultView:{getComputedStyle(el){gcsCalls++;return {fontFamily:el.fontFamily};}},
  getElementsByTagName:()=>lightEls,
  createElement:()=>({getContext:()=>fakeCtx}),
 };
 const absent=nativeAbsentFonts(fakeRoot,new Map());
 assert.deepEqual(absent,['missingshadowa','missingshadowb']);
 // Only body, host, and shadowP (3 elements), skipping head, style, and all 50 <path> elements.
 assert.equal(gcsCalls,3);
 // 2 baseline measurements (monospace + serif) + 2 probes per missing family = 6 (instead of 8 without caching).
 assert.equal(measureCalls,6);
});


test('nativeAbsentFonts scans nested open Shadow DOM, ignores errored @font-face entries, and parses single-quoted stacks',()=>{
 const nestedShadowEl={id:'nested'};
 const nestedHost={id:'nested-host',shadowRoot:{querySelectorAll:()=>[nestedShadowEl]}};
 const outerShadowEl={id:'outer'};
 const lightHost={id:'light-host',shadowRoot:{querySelectorAll:()=>[outerShadowEl,nestedHost]}};
 const lightEl={id:'light'};
 const stacks=new Map([
  [lightEl,"'Segoe UI', \"LoadedFace\", \"BrokenFace\", sans-serif"],
  [lightHost,'sans-serif'],
  [outerShadowEl,'"SF Pro Display", Menlo, monospace'],
  [nestedHost,'sans-serif'],
  [nestedShadowEl,"'Helvetica Neue', Consolas, sans-serif"],
 ]);
 const installedFamilies=new Set(['dejavu sans']);
 const root={
  fonts:new Set([
   {family:'"LoadedFace"',status:'loaded'},
   {family:'"BrokenFace"',status:'error'},
  ]),
  defaultView:{getComputedStyle:el=>({fontFamily:stacks.get(el)??'sans-serif'})},
  getElementsByTagName:()=>[lightEl,lightHost],
  createElement:()=>({
   getContext:()=>({
    font:'',
    measureText(){
     const m=/^64px "([^"]+)", (monospace|serif)$/.exec(this.font);
     if(m&&installedFamilies.has(m[1])) return {width:123};
     return {width:this.font.endsWith('monospace')?100:200};
    },
   }),
  }),
 };
 const installed=new Map();
 assert.deepEqual(nativeAbsentFonts(root,installed),[
  'brokenface',
  'consolas',
  'helvetica neue',
  'menlo',
  'segoe ui',
  'sf pro display',
 ]);
 assert.equal(installed.has('loadedface'),false,'loaded @font-face family must not be probed or shadowed');
});

 test('nativeAbsentFonts does not report an installed font that has no Latin letters',()=>{
  // Its letters come from the next font of the stack, so only the height of the text tells that it is there.
  const height={'"noto sans myanmar"':[79,38],monospace:[53,19],serif:[57,14]};
  const context={font:'',measureText(){
   const stack=this.font.replace('64px ','').split(', '),first=stack.find(name=>height[name]);
   return {width:stack.at(-1)==='monospace'?100:110,fontBoundingBoxAscent:height[first][0],fontBoundingBoxDescent:height[first][1]};
  }};
  const root={fonts:new Set(),defaultView:{getComputedStyle:()=>({fontFamily:'Padauk, "Noto Sans Myanmar", sans-serif'})},
   getElementsByTagName:()=>[{localName:'span'}],createElement:()=>({getContext:()=>context})};
  assert.deepEqual(nativeAbsentFonts(root,new Map()),['padauk']);
 });

 test('Row 2553: installScriptFontRecorder tracks lossy replaceSync and replace per sheet without colliding on identical lossy CSSOM text',async()=>{
  const reports=[];
  class FakeSheet{
   constructor(){this.cssRules=[];}
   replaceSync(text){
    if(text==='@import url(x);') throw new Error('NotAllowedError');
    this.cssRules=text.includes('var(--')
     ? [{cssText:'.card { background-image: ; background-size: cover; }'}]
     : [{cssText:text}];
   }
   replace(text){
    return Promise.resolve().then(()=>{this.replaceSync(text);return this;});
   }
  }
  const sandbox={
   [scriptFontsBinding]:payload=>reports.push(JSON.parse(payload)),
   FontFace:class FakeFontFace{},
   CSSStyleSheet:FakeSheet,
   document:{fonts:new Set(),baseURI:'https://www.bing.com/'},
   btoa:s=>Buffer.from(s,'binary').toString('base64'),
   queueMicrotask:fn=>Promise.resolve().then(fn),
  };
  const ctx=vm.createContext(sandbox);
  vm.runInContext(`(${installScriptFontRecorder})(${JSON.stringify(scriptFontsBinding)},${JSON.stringify(scriptFontsLossySlot)})`,ctx);
  assert.equal(vm.runInContext('CSSStyleSheet.prototype.replaceSync.name',ctx),'replaceSync');
  assert.equal(vm.runInContext('CSSStyleSheet.prototype.replaceSync.length',ctx),1);
  assert.equal(vm.runInContext('Function.prototype.toString.call(CSSStyleSheet.prototype.replaceSync)',ctx),'function replaceSync() { [native code] }');
  assert.equal(vm.runInContext('CSSStyleSheet.prototype.replace.name',ctx),'replace');
  assert.equal(vm.runInContext('CSSStyleSheet.prototype.replace.length',ctx),1);
  assert.equal(vm.runInContext('Function.prototype.toString.call(CSSStyleSheet.prototype.replace)',ctx),'function replace() { [native code] }');
  assert.equal(vm.runInContext('Object.getOwnPropertyNames(globalThis).includes("__charioxScriptFontsLossy")',ctx),false);
  // Non-lossy and non-var() sheets do not emit reports; errors propagate natively.
  vm.runInContext('const plain=new CSSStyleSheet(); plain.replaceSync(".a{color:red}");',ctx);
  assert.throws(()=>vm.runInContext('new CSSStyleSheet().replaceSync("@import url(x);")',ctx),/NotAllowedError/);
  await new Promise(r=>setTimeout(r,20));
  assert.equal(reports.length,0);
  // Two distinct sheets with identical selector and identical lossy CSSOM text keep separate raw sources.
  vm.runInContext(`
    const s1 = new CSSStyleSheet();
    s1.replaceSync(".card{background:var(--first);background-size:cover}");
    const s2 = new CSSStyleSheet();
    s2.replaceSync(".card{background:var(--second);background-size:cover}");
    globalThis.__rootA = { adoptedStyleSheets: [s1] };
    globalThis.__rootB = { adoptedStyleSheets: [s2] };
    globalThis.__rootBoth = { adoptedStyleSheets: [s1, plain, s2] };
    globalThis.__s1 = s1;
  `,ctx);
  await new Promise(r=>setTimeout(r,20));
  assert.equal(reports.length,1);
  assert.equal(reports[0].lossyVersion,2);
  const lookup = expr => JSON.parse(vm.runInContext(`JSON.stringify(globalThis[Symbol.for(${JSON.stringify(scriptFontsLossySlot)})](${expr}))`, ctx));
  assert.deepEqual(lookup('__rootA'), { len: 1, items: [[0, '.card { background-image: ; background-size: cover; }\n', '.card{background:var(--first);background-size:cover}']] });
  assert.deepEqual(lookup('__rootB'), { len: 1, items: [[0, '.card { background-image: ; background-size: cover; }\n', '.card{background:var(--second);background-size:cover}']] });
  assert.deepEqual(lookup('__rootBoth'), {
   len: 3,
   items: [
    [0, '.card { background-image: ; background-size: cover; }\n', '.card{background:var(--first);background-size:cover}'],
    [2, '.card { background-image: ; background-size: cover; }\n', '.card{background:var(--second);background-size:cover}'],
   ]
  });
  // Replacing a lossy sheet with non-lossy CSS clears its recorded source and bumps lossyVersion.
  vm.runInContext('__s1.replaceSync(".card{color:blue}")',ctx);
  await new Promise(r=>setTimeout(r,20));
  assert.equal(reports.length,2);
  assert.equal(reports[1].lossyVersion,3);
  assert.equal(lookup('__rootA'), null);
  assert.deepEqual(lookup('__rootB'), { len: 1, items: [[0, '.card { background-image: ; background-size: cover; }\n', '.card{background:var(--second);background-size:cover}']] });
  // Async replace() resolves to the sheet and records its lossy source per sheet too.
  await vm.runInContext('__s1.replace(".card{background:var(--async);background-size:cover}").then(r=>{if(r!==__s1)throw new Error("wrong return")})',ctx);
  await new Promise(r=>setTimeout(r,20));
  assert.equal(reports.length,3);
  assert.equal(reports[2].lossyVersion,4);
  assert.deepEqual(lookup('__rootA'), { len: 1, items: [[0, '.card { background-image: ; background-size: cover; }\n', '.card{background:var(--async);background-size:cover}']] });
 });

 test('Row 2553: BrowserPageFonts tracks lossyVersion per main-frame context and clears on navigation',()=>{
  const store=new BrowserPageFonts({targetsBySession:new Map([['s1','t1']])});
  store.observe({sessionId:'s1',method:'Runtime.executionContextCreated',params:{context:{id:9,auxData:{isDefault:true,frameId:'t1'}}}});
  store.observe({
   sessionId:'s1',
   method:'Runtime.bindingCalled',
   params:{
    name:scriptFontsBinding,
    executionContextId:9,
    payload:JSON.stringify({faces:[],lossyVersion:2})
   }
  });
  const first=store.of('t1');
  assert.ok(first && first.serial>0);
  assert.equal(first.lossyVersion,2);
  // Unchanged payload does not bump serial
  store.observe({
   sessionId:'s1',
   method:'Runtime.bindingCalled',
   params:{
    name:scriptFontsBinding,
    executionContextId:9,
    payload:JSON.stringify({faces:[],lossyVersion:2})
   }
  });
  assert.equal(store.of('t1')?.serial,first.serial);
  // Updated lossyVersion bumps serial
  store.observe({
   sessionId:'s1',
   method:'Runtime.bindingCalled',
   params:{
    name:scriptFontsBinding,
    executionContextId:9,
    payload:JSON.stringify({faces:[],lossyVersion:3})
   }
  });
  assert.equal(store.of('t1')?.lossyVersion,3);
  assert.ok((store.of('t1')?.serial ?? 0) > first.serial);
  // Navigation clears lossyVersion and bumps serial
  const prevSerial=store.of('t1').serial;
  store.observe({sessionId:'s1',method:'Runtime.executionContextDestroyed',params:{executionContextId:9}});
  assert.equal(store.of('t1')?.lossyVersion,0);
  assert.ok((store.of('t1')?.serial ?? 0) > prevSerial);
 });
