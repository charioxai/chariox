// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {domPrimitives} from './dom-primitives.js'
import {isCaptureNode} from './capture-exclusions.js'
import {exactCaptureError} from './dom-geometry-guard.js'
const p=domPrimitives
let documentCheck=()=>{}
const hosts=p ? new p.WeakMap<Element,boolean>() : null
export function hasObservedShadow(element:Element):boolean {return !!hosts&&!!p!.mapGet(hosts,element)}
export function assertPaintObservation():void {documentCheck()}
// Install only in the isolated App, before author scripts. Opaque closed roots
// cannot be read through shadowRoot. Record their creation using the original
// operation; refuse parser-created roots and unobserved author realms outright.
export function installPaintObservation(parserShadow:boolean):void {
  const n=p!,define=Object.defineProperty,apply=Reflect.apply
  const query=Function.prototype.call.bind(Element.prototype.querySelectorAll)
  const queryFragment=Function.prototype.call.bind(DocumentFragment.prototype.querySelectorAll)
  const added=Function.prototype.call.bind(Object.getOwnPropertyDescriptor(MutationRecord.prototype,'addedNodes')!.get!)
  let unsupported=parserShadow
  const wrap=(prototype:object,key:string,check:(receiver:unknown,args:unknown[])=>void)=>{
    const descriptor=Object.getOwnPropertyDescriptor(prototype,key)
    if(!descriptor?.value)return
    const original=descriptor.value
    define(prototype,key,{...descriptor,configurable:false,writable:false,value:function(this:unknown,...args:unknown[]){check(this,args);return apply(original,this,args)}})
  }
  wrap(Element.prototype,'attachShadow',e=>n.mapSet(hosts!,e as Element,true))
  for(const prototype of [Element.prototype,ShadowRoot.prototype])for(const key of ['setHTMLUnsafe','setHTML'])wrap(prototype,key,()=>{unsupported=true})
  for(const key of ['parseHTMLUnsafe','parseHTML'])wrap(Document,key,()=>{unsupported=true})
  for(const key of ['open','write','writeln'])wrap(Document.prototype,key,doc=>{if(doc===document)unsupported=true})
  const scan=(node:Node)=>{
    if(n.nodeType(node)!==1||isCaptureNode(node))return
    const element=node as Element
    if(n.matches(element,'iframe,object,embed,template[shadowrootmode]'))unsupported=true
    const elements=query(element,'iframe,object,embed,template[shadowrootmode]')
    for(let i=0;i<n.nodeCount(elements);i++)if(!isCaptureNode(n.nodeAt(elements,i)!))unsupported=true
  }
  const copying=(node:Node)=>{
    const type=n.nodeType(node)
    if(type===1&&(hasObservedShadow(node as Element)||n.shadow(node as Element)))unsupported=true
    if(type!==1&&type!==9&&type!==11)return
    const list=type===9 ? n.query(node as Document,'*') : type===11 ? queryFragment(node,'*') : query(node,'*')
    for(let i=0;i<n.nodeCount(list);i++){const e=n.nodeAt(list,i) as Element;if(hasObservedShadow(e)||n.shadow(e))unsupported=true}
  }
  // Clonable closed roots remain opaque on the new host. Trusted rendering
  // uses the operation saved before these author-facing observation hooks.
  wrap(Node.prototype,'cloneNode',node=>copying(node as Node))
  wrap(Document.prototype,'importNode',(_,args)=>copying(args[0] as Node))
  const records=(items:MutationRecord[])=>{for(let i=0;i<items.length;i++){const nodes=added(items[i]);for(let j=0;j<n.nodeCount(nodes);j++)scan(n.nodeAt(nodes,j)!)}}
  const observer=new MutationObserver(records),take=Function.prototype.call.bind(MutationObserver.prototype.takeRecords)
  observer.observe(document,{childList:true,subtree:true})
  documentCheck=()=>{records(take(observer));scan(n.root(document));if(unsupported)throw new n.Error(exactCaptureError)}
}
