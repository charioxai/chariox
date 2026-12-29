// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-11: bind delayed creations to an admitted source activation.
// The isolated observer only cancels evidence; it cannot grant input authority.
const WORLD = 'chariox-popup-activation';
const BINDING = 'charioxPopupNativeInput';
const OBSERVER = `(()=>{if(globalThis.charioxPopupObserver)return;globalThis.charioxPopupObserver=true;for(const event of ['pointerdown','keydown','touchstart'])addEventListener(event,e=>{if(e.isTrusted)globalThis.${BINDING}('')},true)})()`;
export class BrowserPopupEvidence {
  constructor(limit = 128) {
    this.limit = limit;
    this.targets = new Map();
    this.sources = new Map();
  }
  clear() {
    this.off?.();this.off=null;this.connection=null;
    this.targets.clear();this.sources.clear();
  }
  async source(browser, tab) {
    const connection=await browser.ensureConnection();
    if(this.connection!==connection){this.clear();this.connection=connection;this.off=connection.subscribe(message=>this.observe(message));}
    const sessionId=await browser.ensureTargetSession(connection,tab.target_id);
    if(this.connection!==connection)return {sessionId,sessions:new Set(),installing:new Map(),actionId:null,dispatches:0,expires:0,opens:[]};
    let source=this.sources.get(tab.target_id);
    if(source?.sessionId!==sessionId)source=null;
    if(!source){
      source={sessionId,sessions:new Set(),installing:new Map(),actionId:null,dispatches:0,expires:0,opens:[]};
      this.sources.set(tab.target_id,source);
      while(this.sources.size>this.limit)this.sources.delete(this.sources.keys().next().value);
    }
    const sessions=[sessionId,...[...(browser.frameSessions?.sessions??[])].filter(([,entry])=>entry.targetId===tab.target_id).map(([id])=>id)];
    source.sessions=new Set([...source.sessions].filter(id=>sessions.includes(id)));
    for(const id of sessions){
      if(source.sessions.has(id))continue;
      let pending=source.installing.get(id);
      if(!pending){
        pending=(async()=>{
          // MP-08/MP-11: child CDP sessions enable Page, but binding events require Runtime.
          await connection.send('Runtime.enable',{},id);
          const {frameTree}=await connection.send('Page.getFrameTree',{},id);
          await connection.send('Runtime.addBinding',{name:BINDING,executionContextName:WORLD},id);
          await connection.send('Page.addScriptToEvaluateOnNewDocument',{source:OBSERVER,worldName:WORLD},id);
          const install=async tree=>{
            const {executionContextId}=await connection.send('Page.createIsolatedWorld',{frameId:tree.frame.id,worldName:WORLD},id);
            await connection.send('Runtime.evaluate',{expression:OBSERVER,contextId:executionContextId},id);
            for(const child of tree.childFrames??[])await install(child);
          };
          await install(frameTree);
          if(this.connection===connection&&this.sources.get(tab.target_id)===source)source.sessions.add(id);
        })().finally(()=>{if(source.installing.get(id)===pending)source.installing.delete(id);});
        source.installing.set(id,pending);
      }
      await pending;
      if(this.connection!==connection)return source;
    }
    return source;
  }
  /** Installs the observer before the first input: its five page round trips held a person's first click 11-15 ms.
   * A failure (a navigation, a closed tab) leaves the first input to install it, as before. */
  async prepare(browser, tab) {
    try { await this.source(browser, tab); } catch { /* the first input installs it */ }
  }
  observe(message) {
    if(message.method==='Chariox.browserDisconnected'){this.clear();return;}
    const source=[...this.sources.values()].find(s=>s.sessions.has(message.sessionId));
    if(message.method==='Runtime.bindingCalled'&&message.params?.name===BINDING&&source&&!source.dispatches){source.actionId=null;source.opens=[];}
    if(message.method==='Page.windowOpen'&&source&&message.params?.userGesture&&source.actionId&&Date.now()<=source.expires){
      source.opens.push(source.actionId);if(source.opens.length>this.limit)source.opens.shift();
    }
    if(message.method!=='Target.targetCreated')return;
    const target=message.params?.targetInfo,opener=this.sources.get(target?.openerId);
    if(target?.type!=='page'||typeof target.targetId!=='string'||!opener?.actionId)return;
    // Synchronous dispatch is direct evidence; asynchronous creation must also
    // carry Chromium's retained user activation, before any later native input.
    const actionId=opener.opens.shift()??(opener.dispatches?opener.actionId:null);
    if(!actionId||Date.now()>opener.expires)return;
    this.targets.set(target.targetId,{actionId,seen:false});
    while(this.targets.size>this.limit)this.targets.delete(this.targets.keys().next().value);
  }
  async capture(browser, tab, actionId, operation) {
    if(typeof actionId!=='string'||!actionId)return operation(()=>{});
    const sessionId=browser.sessionsByTarget?.get?.(tab.target_id);
    if(sessionId&&browser.leavingPage?.(tab.target_id,browser.connection,sessionId)&&!this.sources.get(tab.target_id)?.sessions?.has(sessionId))return operation(()=>{});
    const source=await this.source(browser,tab);
    let active=0;
    try{return await operation(()=>{
      source.actionId=actionId;source.expires=Date.now()+5000;source.opens=[];++source.dispatches;++active;
      let ended=false;
      return ()=>{if(ended)return;ended=true;active=Math.max(0,active-1);source.dispatches=Math.max(0,source.dispatches-1);};
    });}catch(error){
      if(source.actionId===actionId){source.actionId=null;source.opens=[];}
      for(const [target,evidence]of this.targets)if(evidence.actionId===actionId)this.targets.delete(target);
      throw error;
    }finally{if(active>0)source.dispatches=Math.max(0,source.dispatches-active);}
  }
  inventory(tabs) {
    const live=new Set(tabs.map(tab=>tab.target_id));
    for(const [target,source]of this.sources){if(Date.now()>source.expires){source.actionId=null;source.opens=[];}if(source.seen&&!live.has(target))this.sources.delete(target);else if(live.has(target))source.seen=true;}
    for(const [target,evidence]of this.targets){if(live.has(target))evidence.seen=true;else if(evidence.seen)this.targets.delete(target);}
    return Object.fromEntries(tabs.flatMap(tab=>{const evidence=this.targets.get(tab.target_id);return evidence?[[tab.tab_id,evidence.actionId]]:[];}));
  }
}

// A wheel is no user activation, so it cannot open a window: it needs no observer installed in the page, whose renderer
// round trips made a person's first scroll wait 5 s on a busy page (r55) and held the input lane behind it.
export const popupActionId = command => (command.input?.kind === 'scroll' || (command.input?.kind === 'mirror' && command.input?.action?.kind === 'scroll')) ? null : command._action_id;
