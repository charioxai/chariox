// Row 2423: Mirror2 :fullscreen / ::backdrop CSS sanitization and observer UA state propagation.
import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import { mirror2ObserverExpression, sanitizeMirrorCss } from './kernel-browser-mirror2-observer.mjs';

const rewrite = css => sanitizeMirrorCss(css, 'https://site.example/', () => null);

test('Row 2423: :fullscreen, :-webkit-full-screen, :-moz-full-screen rewrite to [chariox-fullscreen] while preserving ::backdrop', () => {
  assert.equal(
    rewrite('#player:fullscreen{background:#000}#player:fullscreen::backdrop{background:rgb(10,20,30)}'),
    '#player[chariox-fullscreen]{background:#000}#player[chariox-fullscreen]::backdrop{background:rgb(10,20,30)}'
  );
  assert.equal(
    rewrite('video:-webkit-full-screen,iframe:-moz-full-screen,:not(:fullscreen){display:block}'),
    'video[chariox-fullscreen],iframe[chariox-fullscreen],:not([chariox-fullscreen]){display:block}'
  );
});

test('Row 2423: escaped colons, comments, attribute values, and declarations containing :fullscreen stay literal', () => {
  const css = String.raw`/* :fullscreen */[data-x=":fullscreen"] .fs\:fullscreen::after{content:":fullscreen"}`;
  assert.equal(rewrite(css), css);
  const decl = '--mode:fullscreen;color:red';
  assert.equal(rewrite(decl), decl);
});

test('Row 2423: observer strips forged chariox-fullscreen, gates tile/frame state to fullscreen-only, and tracks transitions across video/wrapper/iframe/shadow', () => {
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1', position: 'static',
    overflowX: 'visible', overflowY: 'visible', transform: 'none', perspective: 'none',
    filter: 'none', backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none',
    contain: 'none', willChange: 'auto', contentVisibility: 'visible', mixBlendMode: 'normal',
    fontFamily: 'sans-serif', paddingLeft: '0px', paddingTop: '0px',
  };
  const makeDoc = (title) => ({
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title,
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, fullscreenElement: null, addEventListener() {}, removeEventListener() {},
    getSelection: () => null, visibilityState: 'visible', childNodes: [],
  });
  const doc = makeDoc('top');
  const innerDoc = makeDoc('inner');
  const allNodes = [];
  const makeNode = (tag, parent, ownerDoc, attrs = {}, extra = {}) => {
    const attrMap = new Map(Object.entries(attrs));
    const node = {
      nodeType: 1, tagName: tag.toUpperCase(), localName: tag, namespaceURI: 'http://www.w3.org/1999/xhtml',
      get attributes() { return [...attrMap.entries()].map(([name, value]) => ({ name, value })); },
      childNodes: [], children: [],
      validity: { customError: false }, validationMessage: '',
      parentNode: parent, parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: ownerDoc, isConnected: true, assignedSlot: null,
      scrollLeft: 0, scrollTop: 0, scrollWidth: 320, scrollHeight: 180,
      clientLeft: 0, clientTop: 0, clientWidth: 320, clientHeight: 180,
      offsetWidth: 320, offsetHeight: 180,
      getAttribute: (name) => attrMap.has(name) ? attrMap.get(name) : null,
      hasAttribute: (name) => attrMap.has(name),
      getRootNode: () => extra.root ?? ownerDoc,
      getBoundingClientRect: () => ({ x: 0, y: 0, left: 0, top: 0, width: 320, height: 180, right: 320, bottom: 180 }),
      matches: (sel) => {
        if (sel === ':fullscreen') return Boolean(node._fs);
        if (sel === ':popover-open') return Boolean(node._popOpen);
        if (sel === ':defined') return true;
        return false;
      },
      querySelectorAll: () => [],
      _style: { ...defaultStyle },
      _fs: Boolean(extra.fs),
      _popOpen: Boolean(extra.popOpen),
      ...extra.props,
    };
    if (parent) { parent.childNodes.push(node); if (parent.children) parent.children.push(node); }
    allNodes.push(node);
    return node;
  };

  const html = makeNode('html', null, doc);
  const body = makeNode('body', html, doc);
  doc.documentElement = html; doc.body = body; doc.childNodes = [html]; html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes.filter(n => n.ownerDocument === doc);

  const forged = makeNode('div', body, doc, { id: 'forged', 'chariox-fullscreen': '' });
  // <video popover> with :popover-open active in initial snapshot AND fullscreen -> must emit ONLY { fullscreen: true } (never popover_open).
  const video = makeNode('video', body, doc, { id: 'vid', popover: 'manual' }, { fs: true, popOpen: true });
  doc.fullscreenElement = video;

  // Wrapper element with open shadow root containing a fullscreenable element.
  const host = makeNode('x-player', body, doc, { id: 'host' });
  const shadow = { nodeType: 11, host, childNodes: [], adoptedStyleSheets: [], activeElement: null, fullscreenElement: null, addEventListener() {}, removeEventListener() {} };
  host.shadowRoot = shadow;
  const shadowStage = makeNode('div', shadow, doc, { id: 'stage' }, { root: shadow });

  // Nested same-origin iframe with popover attr (frame kind -> must emit ONLY fullscreen, never popover_open).
  const innerHtml = makeNode('html', null, innerDoc);
  const innerBody = makeNode('body', innerHtml, innerDoc);
  innerDoc.documentElement = innerHtml; innerDoc.body = innerBody; innerDoc.childNodes = [innerHtml]; innerHtml.parentNode = innerDoc;
  innerDoc.getElementsByTagName = () => allNodes.filter(n => n.ownerDocument === innerDoc);
  const innerWrap = makeNode('div', innerBody, innerDoc, { id: 'innerWrap' });
  const iframe = makeNode('iframe', body, doc, { id: 'emb', popover: 'manual' }, { popOpen: true, props: { contentDocument: innerDoc } });

  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 432, innerHeight: 784, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: (el) => el._style ?? defaultStyle,
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout: () => {},
  };
  innerDoc.defaultView = win;
  const ctx = vm.createContext(win);
  vm.runInContext('window = globalThis; top = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = ctx.__charioxMirror2.get('s1');
  const snap = obs.snapshot([]);

  const byAttr = (id) => snap.nodes.find(n => n.attrs?.id === id);
  const forgedRec = byAttr('forged');
  assert.ok(forgedRec, 'forged element mirrored');
  assert.equal('chariox-fullscreen' in (forgedRec.attrs ?? {}), false, 'forged chariox-fullscreen attr stripped');

  const plain = v => v === undefined ? undefined : JSON.parse(JSON.stringify(v));
  const vidRec = byAttr('vid');
  assert.equal(vidRec?.kind, 'tile');
  assert.deepEqual(plain(vidRec?.state), { fullscreen: true }, 'tile emits only fullscreen, never popover_open');

  const embRec = byAttr('emb');
  assert.equal(embRec?.kind, 'frame');
  assert.equal(embRec?.state, undefined, 'non-fullscreen popover frame emits no popover_open state');

  const hostRec = byAttr('host');
  const stageRec = byAttr('stage');
  const innerWrapRec = byAttr('innerWrap');
  assert.ok(hostRec && stageRec && innerWrapRec);

  // Transition 1: exit video fullscreen, enter shadow host + shadow stage fullscreen.
  video._fs = false;
  host._fs = true;
  shadowStage._fs = true;
  doc.fullscreenElement = host;
  shadow.fullscreenElement = shadowStage;
  const d1 = obs.drain();
  const stateOps1 = (d1?.ops ?? []).filter(o => o.op === 'state');
  assert.deepEqual(plain(stateOps1.find(o => o.id === vidRec.id)?.state), { fullscreen: false });
  assert.deepEqual(plain(stateOps1.find(o => o.id === hostRec.id)?.state), { fullscreen: true });
  assert.deepEqual(plain(stateOps1.find(o => o.id === stageRec.id)?.state), { fullscreen: true });

  // Transition 2: switch to iframe + innerWrap fullscreen; iframe has popover + :popover-open but must emit ONLY { fullscreen: true }.
  host._fs = false;
  shadowStage._fs = false;
  shadow.fullscreenElement = null;
  iframe._fs = true;
  innerWrap._fs = true;
  doc.fullscreenElement = iframe;
  innerDoc.fullscreenElement = innerWrap;
  const d2 = obs.drain();
  const stateOps2 = (d2?.ops ?? []).filter(o => o.op === 'state');
  assert.deepEqual(plain(stateOps2.find(o => o.id === hostRec.id)?.state), { fullscreen: false });
  assert.deepEqual(plain(stateOps2.find(o => o.id === stageRec.id)?.state), { fullscreen: false });
  assert.deepEqual(plain(stateOps2.find(o => o.id === embRec.id)?.state), { fullscreen: true }, 'iframe frame emits only fullscreen, never popover_open');
  assert.deepEqual(plain(stateOps2.find(o => o.id === innerWrapRec.id)?.state), { fullscreen: true });

  // Transition 3: exit fullscreen cleanly.
  iframe._fs = false;
  innerWrap._fs = false;
  doc.fullscreenElement = null;
  innerDoc.fullscreenElement = null;
  const d3 = obs.drain();
  const stateOps3 = (d3?.ops ?? []).filter(o => o.op === 'state');
  assert.deepEqual(plain(stateOps3.find(o => o.id === embRec.id)?.state), { fullscreen: false });
  assert.deepEqual(plain(stateOps3.find(o => o.id === innerWrapRec.id)?.state), { fullscreen: false });

  assert.ok(forged);
  obs.dispose();
});

test('row 2424: observer emits video chariox-intrinsic dimensions on snapshot and refreshes on fullscreen', () => {
  class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return []; } }
  class FakePerformanceObserver { observe() {} disconnect() {} }
  const defaultStyle = {
    display: 'block', visibility: 'visible', opacity: '1', position: 'static',
    overflowX: 'visible', overflowY: 'visible', transform: 'none', perspective: 'none',
    filter: 'none', backdropFilter: 'none', rotate: 'none', scale: 'none', translate: 'none',
    contain: 'none', willChange: 'auto', contentVisibility: 'visible', mixBlendMode: 'normal',
    fontFamily: 'sans-serif', paddingLeft: '0px', paddingTop: '0px',
  };
  const doc = {
    nodeType: 9, compatMode: 'CSS1Compat', readyState: 'complete', title: 'top',
    baseURI: 'https://example.test/', location: { href: 'https://example.test/', hash: '' },
    styleSheets: [], adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null, fullscreenElement: null, addEventListener() {}, removeEventListener() {},
    getSelection: () => null, visibilityState: 'visible', childNodes: [],
  };
  const allNodes = [];
  const mkEl = (tag, parent, attrs = {}, extra = {}) => {
    const entries = Object.entries(attrs).map(([name, value]) => ({ name, value }));
    const el = {
      nodeType: 1, namespaceURI: 'http://www.w3.org/1999/xhtml',
      localName: tag, tagName: tag.toUpperCase(),
      ownerDocument: doc, parentNode: parent,
      get parentElement() { return this.parentNode?.nodeType === 1 ? this.parentNode : null; },
      attributes: entries, childNodes: [], children: [],
      style: { cssText: '' }, baseURI: 'https://example.test/',
      scrollLeft: 0, scrollTop: 0, clientLeft: 0, clientTop: 0,
      clientWidth: 432, clientHeight: 242, offsetWidth: 432, offsetHeight: 242,
      videoWidth: extra.videoWidth ?? 0, videoHeight: extra.videoHeight ?? 0,
      readyState: extra.readyState ?? 4,
      _fs: Boolean(extra.fs), isConnected: true,
      get firstChild() { return this.childNodes[0] ?? null; },
      get firstElementChild() { return this.children[0] ?? null; },
      getAttribute: n => entries.find(a => a.name === n)?.value ?? null,
      hasAttribute: n => entries.some(a => a.name === n),
      matches(sel) { return sel === ':fullscreen' ? this._fs : false; },
      getBoundingClientRect() { return { x: 0, y: 0, left: 0, top: 0, width: this.offsetWidth, height: this.offsetHeight, right: this.offsetWidth, bottom: this.offsetHeight }; },
      getClientRects() { return [this.getBoundingClientRect()]; },
      getRootNode() { return doc; },
    };
    if (parent) {
      parent.childNodes.push(el);
      if (parent.children) parent.children.push(el);
    }
    allNodes.push(el);
    return el;
  };
  const html = mkEl('html', null);
  const body = mkEl('body', html);
  doc.documentElement = html; doc.body = body; doc.childNodes = [html]; html.parentNode = doc;
  doc.getElementsByTagName = () => allNodes;
  const frame = mkEl('div', body, { id: 'player' });
  const video = mkEl('video', frame, { id: 'vid' }, { videoWidth: 1280, videoHeight: 720 });
  const win = {
    document: doc, MutationObserver: FakeMutationObserver, PerformanceObserver: FakePerformanceObserver,
    AbortController, Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    devicePixelRatio: 1, innerWidth: 432, innerHeight: 784, scrollX: 0, scrollY: 0,
    performance: { now: () => 1000 },
    getComputedStyle: () => defaultStyle,
    addEventListener() {}, removeEventListener() {}, URL,
    setTimeout: () => 1, clearTimeout: () => {},
  };
  const ctx = vm.createContext(win);
  vm.runInContext('window = globalThis; top = globalThis; document.defaultView = globalThis;', ctx);
  vm.runInContext(mirror2ObserverExpression(), ctx);
  const obs = ctx.__charioxMirror2.get('s2');
  const snap = obs.snapshot([]);
  const vidRec = snap.nodes.find(n => n.kind === 'tile' && n.tag === 'video');
  assert.ok(vidRec, 'video tile record exists');
  assert.equal(vidRec.attrs?.['chariox-intrinsic'], '1280x720', 'snapshot emits video natural dimensions');

  // SPA video switch to portrait 720x1280 before entering fullscreen on wrapper #player.
  video.videoWidth = 720;
  video.videoHeight = 1280;
  frame._fs = true;
  doc.fullscreenElement = frame;
  const delta = obs.drain();
  const attrOp = (delta?.ops ?? []).find(o => o.op === 'attr' && o.id === vidRec.id && o.name === 'chariox-intrinsic');
  assert.equal(attrOp?.value, '720x1280', 'reconcileFullscreen refreshes video chariox-intrinsic');
  obs.dispose();
});
