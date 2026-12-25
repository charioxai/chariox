// MP-08/MP-10/MP-11 supplementary bounds; real FontFace lifecycle is browser-tested.
import test from 'node:test';
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import vm from 'node:vm';
import {nativeFontRequirements, nativeAbsentFonts} from './kernel-browser-mirror2-fonts.mjs';
import {BrowserPageFonts, scriptFontsBinding, scriptFontsCss} from './browser-page-fonts.mjs';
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

test('BrowserPageFonts records validated lossySheets across main and child frames and drops per context',()=>{
 const store=new BrowserPageFonts({targetsBySession:new Map([['s1','t1']])});
 store.observe({sessionId:'s1',method:'Runtime.executionContextCreated',params:{context:{id:1,auxData:{isDefault:true,frameId:'t1'}}}});
 store.observe({sessionId:'s1',method:'Runtime.executionContextCreated',params:{context:{id:2,auxData:{isDefault:true,frameId:'child-1'}}}});
 const mainLossy='.card { background-image: ; background-size: cover; }\n';
 const mainClean='.card{background:var(--bg);background-size:cover}\n';
 const childLossy='.sub { border-top-width: ; border-color: red; }\n';
 const childClean='.sub{border:var(--w) solid;border-color:red}\n';
 store.observe({
  sessionId:'s1',method:'Runtime.bindingCalled',
  params:{name:scriptFontsBinding,executionContextId:1,payload:JSON.stringify({
   faces:[],
   lossySheets:[
    [mainLossy,mainClean],
    ['.not-lossy{color:red}','.not-lossy{color:red}'],
    [mainLossy,'.still-lossy { background-image: ; }'],
    [123,'bad'],
   ],
  })},
 });
 assert.deepEqual(store.of('t1')?.adopted,[[mainLossy,mainClean]]);
 assert.equal(store.of('t1')?.css,'');
 // Same-origin child frame reports its own lossy constructed sheet without touching main-frame faces/properties.
 store.observe({
  sessionId:'s1',method:'Runtime.bindingCalled',
  params:{name:scriptFontsBinding,executionContextId:2,payload:JSON.stringify({
   faces:[{family:'ChildOnly',src:'url(https://example.test/c.woff2)',base:'https://example.test/'}],
   lossySheets:[[childLossy,childClean]],
  })},
 });
 assert.equal(store.of('t1')?.css,'');
 assert.deepEqual(store.of('t1')?.adopted,[[mainLossy,mainClean],[childLossy,childClean]]);
 // Destroying child context removes only child lossySheets while keeping main-frame entries intact.
 store.observe({sessionId:'s1',method:'Runtime.executionContextDestroyed',params:{executionContextId:2}});
 assert.deepEqual(store.of('t1')?.adopted,[[mainLossy,mainClean]]);
 // Clearing session contexts resets everything.
 store.observe({sessionId:'s1',method:'Runtime.executionContextsCleared',params:{}});
 assert.deepEqual(store.of('t1')?.adopted,[]);
});

test('installScriptFontRecorder records lossy constructed stylesheets on replaceSync, replace, insertRule, and deleteRule while ignoring style-owned sheets',async()=>{
 const reports=[];
 const fontSet=new Set();
 class FakeFontFace{constructor(family,src){this.family=family;this._src=src;}}
 class FakeCSSRule{constructor(text){this._text=text;} get cssText(){return this._text;}}
 class FakeStyleSheet{get ownerNode(){return this._owner??null;}}
 const parseFake=text=>{
  const out=[];
  for(const part of String(text).split(/(?<=\})/).map(s=>s.trim()).filter(Boolean)){
   if(part.startsWith('@import')) continue;
   const lossy=/background:\s*var\([^)]+\)[^;]*;\s*background-size:\s*([^;}]+)/.exec(part);
   if(lossy){
    const sel=part.slice(0,part.indexOf('{')).trim();
    out.push(new FakeCSSRule(`${sel} { background-image: ; background-size: ${lossy[1].trim()}; }`));
   }else{
    out.push(new FakeCSSRule(part));
   }
  }
  return out;
 };
 let resolvePendingReplace;
 class FakeCSSStyleSheet extends FakeStyleSheet{
  constructor(owner=null){super();this._owner=owner;this._rules=[];}
  get cssRules(){return this._rules;}
  replaceSync(text){this._rules=parseFake(text);}
  replace(text){
   return new Promise(resolve=>{
    resolvePendingReplace=()=>{this._rules=parseFake(text);resolve(this);};
   });
  }
  insertRule(rule,index=0){this._rules.splice(index,0,...parseFake(rule));return index;}
  deleteRule(index){this._rules.splice(index,1);}
 }
 const sandbox={
  [scriptFontsBinding]:payload=>reports.push(JSON.parse(payload)),
  FontFace:FakeFontFace,
  StyleSheet:FakeStyleSheet,
  CSSStyleSheet:FakeCSSStyleSheet,
  CSSRule:FakeCSSRule,
  document:{fonts:fontSet,baseURI:'https://example.test/'},
  btoa:s=>Buffer.from(s,'binary').toString('base64'),
  queueMicrotask:fn=>Promise.resolve().then(fn),
 };
 const ctx=vm.createContext(sandbox);
 vm.runInContext(`(${installScriptFontRecorder})(${JSON.stringify(scriptFontsBinding)})`,ctx);
 for(const [name,len] of [['replaceSync',1],['replace',1],['insertRule',1],['deleteRule',1]]){
  assert.equal(vm.runInContext(`CSSStyleSheet.prototype.${name}.name`,ctx),name);
  assert.equal(vm.runInContext(`CSSStyleSheet.prototype.${name}.length`,ctx),len);
  assert.equal(vm.runInContext(`Function.prototype.toString.call(CSSStyleSheet.prototype.${name})`,ctx),`function ${name}() { [native code] }`);
 }
 // 1. replaceSync records lossy constructed sheet; clean sheet does not report.
 vm.runInContext(`
  globalThis.s = new CSSStyleSheet();
  s.replaceSync('.ok{color:red}');
  s.replaceSync('.card{background:var(--bgImg);background-size:cover}');
 `,ctx);
 await new Promise(r=>setTimeout(r,20));
 assert.equal(reports.length,1);
 assert.equal(reports[0].lossySheets.length,1);
 assert.match(reports[0].lossySheets[0][0],/background-image:\s*;/);
 assert.match(reports[0].lossySheets[0][1],/var\(--bgImg\)/);
 // 2. Async replace superseded by a newer replaceSync must not overwrite the newer clean source.
 vm.runInContext(`
  globalThis.p = s.replace('.card{background:var(--stale);background-size:cover}');
  s.replaceSync('.card{background:var(--fresh);background-size:cover}');
 `,ctx);
 resolvePendingReplace();
 await vm.runInContext('p',ctx);
 await new Promise(r=>setTimeout(r,20));
 assert.match(reports.at(-1).lossySheets[0][1],/var\(--fresh\)/);
 // 3. Style-owned sheet (<style>.sheet with ownerNode !== null) is ignored by insertRule.
 const beforeOwned=reports.length;
 vm.runInContext(`
  const owned = new CSSStyleSheet({ localName: 'style' });
  owned.insertRule('.owned{background:var(--owned);background-size:cover}');
 `,ctx);
 await new Promise(r=>setTimeout(r,20));
 assert.equal(reports.length,beforeOwned);
 // 4. Constructed sheet insertRule records, and deleteRule removes the lossy entry cleanly.
 vm.runInContext(`
  globalThis.s2 = new CSSStyleSheet();
  s2.insertRule('.ins{background:var(--ins);background-size:contain}');
 `,ctx);
 await new Promise(r=>setTimeout(r,20));
 assert.ok(reports.at(-1).lossySheets.some(([,c])=>c.includes('var(--ins)')));
 vm.runInContext('s2.deleteRule(0);',ctx);
 await new Promise(r=>setTimeout(r,20));
 assert.ok(!reports.at(-1).lossySheets.some(([,c])=>c.includes('var(--ins)')));
 // 5. Unbalanced CSS chunk is rejected rather than corrupting later rules or @media wrappers.
 const beforeUnbalanced=reports.length;
 vm.runInContext(`
  const s3 = new CSSStyleSheet();
  s3.replaceSync('.bad{background:var(--bad);background-size:cover');
 `,ctx);
 await new Promise(r=>setTimeout(r,20));
 assert.equal(reports.length,beforeUnbalanced);
});

test('installScriptFontRecorder preserves non-grouping @-rules, tolerates stray top-level }, and verifies cssText alignment',async()=>{
 const reports=[];
 class FakeFontFace{constructor(family,src){this.family=family;this._src=src;}}
 class FakeCSSRule{constructor(text){this._text=text;} get cssText(){return this._text;}}
 class FakeStyleSheet{get ownerNode(){return this._owner??null;}}
 const splitTop=text=>{
  const out=[];let d=0,s=0;
  for(let i=0;i<text.length;i++){
   const c=text[i];
   if(c==='{')d++;
   else if(c==='}'){if(d>0&&--d===0){out.push(text.slice(s,i+1).trim());s=i+1;}else if(d===0){s=i+1;}}
   else if(c===';'&&d===0){out.push(text.slice(s,i+1).trim());s=i+1;}
  }
  if(text.slice(s).trim())out.push(text.slice(s).trim());
  return out.filter(Boolean);
 };
 const toLossy=text=>text
  .replace(/background:\s*var\([^)]+\)\s*;\s*background-size:\s*([^;}]+)/g,'background-image: ; background-size: $1')
  .replace(/margin:\s*var\([^)]+\)\s*;\s*margin-top:\s*([^;}]+)/g,'margin-top: ; margin-top: $1');
 // Faithfully simulates Chromium CSSOM: bare declarations and keyframe blocks (0% { ... })
 // produce 0 top-level rules when parsed outside their enclosing @-rule.
 const parseFake=(text,{dropFirstRule=false}={})=>{
  const out=[];
  for(const part of splitTop(String(text).replace(/\/\*[\s\S]*?\*\//g,' '))){
   if(part.startsWith('@keyframes ')||part.startsWith('@page')){
    out.push(new FakeCSSRule(toLossy(part)));
   }else if(part.startsWith('@media ')){
    const open=part.indexOf('{'),close=part.lastIndexOf('}');
    const inner=parseFake(part.slice(open+1,close)).map(r=>r.cssText).join(' ');
    out.push(new FakeCSSRule(`${part.slice(0,open+1)} ${inner} }`));
   }else if(/^\d+%|^(from|to)\b/.test(part)||!part.includes('{')){
    continue;
   }else{
    out.push(new FakeCSSRule(toLossy(part)));
   }
  }
  if(dropFirstRule&&out.length>0)out.shift();
  return out;
 };
 class FakeCSSStyleSheet extends FakeStyleSheet{
  constructor(){super();this._rules=[];}
  get cssRules(){return this._rules;}
  replaceSync(text){
   // Simulate a whole-sheet vs chunk parse mismatch on sheets containing "@drift;".
   this._rules=parseFake(text,{dropFirstRule:String(text).includes('@drift;')});
  }
  replace(text){this.replaceSync(text);return Promise.resolve(this);}
  insertRule(rule,index=0){this._rules.splice(index,0,...parseFake(rule));return index;}
  deleteRule(index){this._rules.splice(index,1);}
 }
 const sandbox={
  [scriptFontsBinding]:payload=>reports.push(JSON.parse(payload)),
  FontFace:FakeFontFace,
  StyleSheet:FakeStyleSheet,
  CSSStyleSheet:FakeCSSStyleSheet,
  CSSRule:FakeCSSRule,
  document:{fonts:new Set(),baseURI:'https://example.test/'},
  btoa:s=>Buffer.from(s,'binary').toString('base64'),
  queueMicrotask:fn=>Promise.resolve().then(fn),
 };
 const ctx=vm.createContext(sandbox);
 vm.runInContext(`(${installScriptFontRecorder})(${JSON.stringify(scriptFontsBinding)})`,ctx);

 // 1. Non-grouping @-rules (@keyframes, @page) must keep their bodies instead of becoming empty blocks.
 vm.runInContext(`
  const sk = new CSSStyleSheet();
  sk.replaceSync('@keyframes k { 0% { background: var(--bg); background-size: cover; } 100% { opacity: 1; } } @page { margin: var(--m); margin-top: 1cm; }');
 `,ctx);
 await new Promise(r=>setTimeout(r,20));
 const kfEntry=reports.at(-1)?.lossySheets.find(([,c])=>c.includes('@keyframes k'));
 assert.ok(kfEntry,'@keyframes sheet must be recorded');
 assert.match(kfEntry[1],/0%\s*\{\s*background:\s*var\(--bg\)/,'@keyframes body must not be emptied');
 assert.match(kfEntry[1],/100%\s*\{\s*opacity:\s*1/,'@keyframes 100% keyframe must be preserved');
 assert.match(kfEntry[1],/@page\s*\{\s*margin:\s*var\(--m\)/,'@page declarations must not be emptied');

 // 2. Stray top-level '}' must not drive depth negative or break recovery of subsequent lossy rules.
 vm.runInContext(`
  const ss = new CSSStyleSheet();
  ss.replaceSync('.first{color:red} } .after{background:var(--stray);background-size:cover} .tail{color:blue}');
 `,ctx);
 await new Promise(r=>setTimeout(r,20));
 const strayEntry=reports.at(-1)?.lossySheets.find(([,c])=>c.includes('.after'));
 assert.ok(strayEntry,'lossy rule after stray top-level } must still recover cleanly');
 assert.match(strayEntry[1],/\.after\{background:var\(--stray\);background-size:cover\}/);
 assert.match(strayEntry[1],/\.tail\{color:blue\}/);

 // 3. Rule-index drift must never attach one rule's source onto a different lossy rule.
 vm.runInContext(`
  const sd = new CSSStyleSheet();
  sd.replaceSync('@drift; .one{background:var(--one);background-size:cover} .two{background:var(--two);background-size:contain}');
 `,ctx);
 await new Promise(r=>setTimeout(r,20));
 const drifted=reports.at(-1)?.lossySheets.find(([d,c])=>d.includes('.two')&&c.includes('var(--one)'));
 assert.equal(drifted,undefined,'drifted ruleIndex must never substitute .one source onto .two');

 // 4. Nested @media wrapping @keyframes and a sheet with a comment matching LOSSY still recover cleanly.
 vm.runInContext(`
  const sm = new CSSStyleSheet();
  sm.replaceSync('/* ; color: ; */ @media (min-width: 1px) { @keyframes inner { 0% { background: var(--m); background-size: cover; } } .ok { color: green; } }');
 `,ctx);
 await new Promise(r=>setTimeout(r,20));
 const mediaEntry=reports.at(-1)?.lossySheets.find(([,c])=>c.includes('@keyframes inner'));
 assert.ok(mediaEntry,'@media wrapping @keyframes after lossy-looking comment must still recover');
 assert.match(mediaEntry[1],/0%\s*\{\s*background:\s*var\(--m\)/);
 assert.match(mediaEntry[1],/\.ok\s*\{\s*color:\s*green/);
});
