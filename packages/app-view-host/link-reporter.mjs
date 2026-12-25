// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The only script that ever runs in the frame of an email. It tells the App around that frame which link the person
// pressed, as the number the App gave the link (`n` for a press or Enter, `-n` for a long press), and the frame's
// content height (`{ height }`) so a formatted email fits its content instead of scrolling in a small fixed box.
// Nothing else leaves the frame. The rules of the App's page and of the email's frame allow a script by its
// fingerprint alone, and this is the one fingerprint they know, so whatever script an email brings stays off.
// Every listener is set before the email is read, and a link number counts only on an event the person caused.
export const LINK_REPORTER = `(()=>{
const {closest,getAttribute,getBoundingClientRect:rect}=Element.prototype;
const root=document.documentElement,bodyOf=Object.getOwnPropertyDescriptor(Document.prototype,'body')?.get;
let held=false,timer=0,x=0,y=0,lastH=0,lastW=0,loop=0;
const stop=()=>clearTimeout(timer);
const report=(event,sign)=>{
const link=event.isTrusted&&event.target instanceof Element&&closest.call(event.target,'[data-chx-link]');
const number=link?Number(getAttribute.call(link,'data-chx-link')):0;
if(!Number.isSafeInteger(number)||number<=0)return false;
parent.postMessage(sign*number,'*');return true};
const hold=event=>{stop();if(!held)held=report(event,-1);return held};
const fit=()=>{const b=bodyOf?.call(document);if(!(b instanceof Element))return;if(innerWidth!==lastW){lastW=innerWidth;loop=0}
const h=Math.ceil(Math.max(root?rect.call(root).height:0,b.scrollHeight,rect.call(b).height));
if(!Number.isSafeInteger(h)||h<=0||h===lastH)return;
if(h>lastH&&lastH>0&&Math.abs(innerHeight-lastH)<=2){if(++loop>4)return}else loop=0;
lastH=h;parent.postMessage({height:h},'*')};
const watch=()=>{fit();const b=bodyOf?.call(document);if(typeof ResizeObserver==='function'){const ro=new ResizeObserver(fit);if(root)ro.observe(root);if(b instanceof Element)ro.observe(b)}};
if(document.readyState==='loading')addEventListener('DOMContentLoaded',watch,{once:true});else watch();
addEventListener('load',fit,{once:true});
addEventListener('pointerdown',event=>{held=false;stop();if(event.pointerType==='mouse')return;x=event.clientX;y=event.clientY;timer=setTimeout(hold,500,event)},true);
addEventListener('pointermove',event=>{if(Math.hypot(event.clientX-x,event.clientY-y)>10)stop()},true);
addEventListener('pointerup',stop,true);addEventListener('pointercancel',stop,true);
addEventListener('contextmenu',event=>{if(event.pointerType!=='mouse'&&event.pointerType&&hold(event))event.preventDefault()},true);
addEventListener('click',event=>{stop();if(held){held=false;event.preventDefault();event.stopImmediatePropagation()}else if(report(event,1)){event.preventDefault();event.stopImmediatePropagation()}},true);
addEventListener('keydown',event=>{if(event.key==='Enter'&&!event.repeat&&report(event,1)){event.preventDefault();event.stopImmediatePropagation()}},true);
})()`;
/** The SHA-256 of exactly the text above; the test beside it recomputes it. */
export const LINK_REPORTER_HASH = "'sha256-f/rnSrYT1Usan6fTJbq7Rvht4vJW5E1vaMD1Xxij2cg='";
