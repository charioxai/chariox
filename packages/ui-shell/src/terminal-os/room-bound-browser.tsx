// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {memo,useEffect,useRef,useState} from "react"
import {RoomBoundBrowserPage,type RoomBrowserPageProps} from "../kernel-browser/RoomBoundBrowserPage.js"
import {reportUiError} from "./ui-error.js"
/** The full-tab view scales the same Room-bound document without resizing the shared browser. */
export const RoomBoundBrowser = memo(function RoomBoundBrowser(props:RoomBrowserPageProps) {
  const outer=useRef<HTMLDivElement>(null),opened=useRef(false),[scale,setScale]=useState(0)
  useEffect(()=>{
    const element=outer.current!
    const update=(width:number,height:number)=>{
      if(width<=0||height<=0)return
      setScale(Math.min(1,width/props.region.viewport_width,height/props.region.viewport_height))
    }
    const ObserverCtor=element.ownerDocument.defaultView?.ResizeObserver??(typeof ResizeObserver==="function"?ResizeObserver:null)
    if(!ObserverCtor){
      if(!element.ownerDocument.hidden&&!element.closest("[hidden]"))update(element.clientWidth,element.clientHeight)
      return
    }
    const observer=new ObserverCtor(entries=>{
      if(element.ownerDocument.hidden||element.closest("[hidden]"))return
      const entry=entries[entries.length-1]
      const box=entry?.contentBoxSize?.[0]
      if(box)update(box.inlineSize,box.blockSize)
      else if(entry?.contentRect)update(entry.contentRect.width,entry.contentRect.height)
      else update(element.clientWidth,element.clientHeight)
    })
    observer.observe(element)
    return()=>observer.disconnect()
  },[props.region.viewport_width,props.region.viewport_height])
  return <div ref={outer} data-room-bound-browser style={{width:"100%",height:"100%",overflow:"hidden"}}><div style={{width:props.region.viewport_width,height:props.region.viewport_height,transform:`scale(${scale})`,transformOrigin:"top left"}}><RoomBoundBrowserPage {...props} onError={message=>reportUiError("room-browser",message)} key={JSON.stringify([props.binding,props.region.generation,props.region.document_id])} onPaint={()=>{if(opened.current||!props.focused)return;const tile=outer.current?.closest(".room-view-surface");if(tile&&!tile.classList.contains("view-focused"))return;opened.current=true;outer.current?.querySelector("canvas")?.focus({preventScroll:true})}}/></div></div>
})
