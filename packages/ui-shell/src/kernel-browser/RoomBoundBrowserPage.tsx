// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { OpenArea } from "../design-system/OpenArea.js"
import {runtimeCardCopy} from "@chariox/kernel-client/runtime-card-copy"
import {memo,useEffect,useRef,useState} from "react"
import {retryDelayAfter} from "@chariox/terminal-domain"
import type {KernelId,RoomBrowserBinding,RoomBrowserRegion,RoomEnvironmentSnapshot} from "@chariox/terminal-domain"
import type {RoomBrowserHost} from "@chariox/ui-web-platform/room-browser-host"
import type {BoundRoomBrowserContext} from "@chariox/ui-web-platform/room-browser-bound-host"
import {bindBrowserCanvasInput} from "./canvas-text-input.js"
import type {RoomBrowserPage} from "@chariox/kernel-transport/room-browser-page"
import {RoomBrowserPresentationChanged} from "@chariox/kernel-transport/room-browser-presentation"
export type RoomBrowserPageProps={readonly host:RoomBrowserHost;readonly kernelId:KernelId;readonly binding:RoomBrowserBinding;readonly region:RoomBrowserRegion;readonly context:BoundRoomBrowserContext;readonly onPaint?:()=>void;readonly onError?:(message:string)=>void;readonly focused?:boolean}
/** The measured native content rectangle is the only document-to-desktop conversion. */
export const RoomBoundBrowserPage = memo(function RoomBoundBrowserPage({host,kernelId,binding,region,context,onPaint,onError}:RoomBrowserPageProps) {
  const tabId=region.tab_id
  const paintedCallback=useRef(onPaint);paintedCallback.current=onPaint
  const errorCallback=useRef(onError);errorCallback.current=onError
  const failure=(error:unknown)=>{const message=error instanceof Error?error.message:String(error);if(errorCallback.current)errorCallback.current(message);else console.error("Room browser",message)}
  const canvas = useRef<HTMLCanvasElement>(null),showPage=useRef<HTMLButtonElement>(null),[needsActivation,setNeedsActivation]=useState(false)
  useEffect(()=>{
    const element=canvas.current!
    if(!host.openRoom){failure("The Room browser display is unavailable");return}
    let held:Promise<Awaited<ReturnType<NonNullable<RoomBrowserHost["openRoom"]>>>>
    try{held=Promise.resolve(host.openRoom(kernelId,binding,tabId,context))}catch(error){failure(error);return}
    const window=element.ownerDocument.defaultView!
    let closed=false,environment:RoomEnvironmentSnapshot|null=null,presented:Awaited<ReturnType<RoomBrowserPage["presentation"]>>["presentation"]|null=null,painted=false,receivedFrame:{width:number;height:number}|null=null,queue=Promise.resolve(),pendingPaint:number|null=null
    let cycle=0,failures=0,retryTimer:number|undefined,stream:{close():Promise<void>}|null=null,opening=Promise.resolve()
    const hide=()=>{painted=false;element.style.visibility="hidden";if(pendingPaint!==null){window.cancelAnimationFrame(pendingPaint);pendingPaint=null}}
    const show=()=>{
      if(painted||pendingPaint!==null||!environment||!presented||!receivedFrame)return
      const measurement=presented
      // A native move must be presented with its new crop before another pointer/key can act there.
      pendingPaint=window.requestAnimationFrame(()=>{pendingPaint=window.requestAnimationFrame(()=>{
        pendingPaint=null
        if(closed||presented!==measurement||!environment||!receivedFrame)return
        if(receivedFrame.width*environment.viewport.desktop_pixel_height!==receivedFrame.height*environment.viewport.desktop_pixel_width){hide();failure("The Room display size changed");return}
        painted=true;failures=0;element.style.visibility="visible";paintedCallback.current?.()
      })})
    }
    const present=(current:Awaited<ReturnType<RoomBrowserPage["presentation"]>>)=>{
      // A buffered frame painted before this measurement cannot prove that the new native origin is on screen.
      if(presented)receivedFrame=null
      hide();environment=current.environment;presented=current.presentation
      const rect=presented.content_rect,sx=presented.css_width/rect.width,sy=presented.css_height/rect.height
      element.style.left=`${-rect.x*sx}px`;element.style.top=`${-rect.y*sy}px`
      element.style.width=`${environment.viewport.desktop_pixel_width*sx}px`;element.style.height=`${environment.viewport.desktop_pixel_height*sy}px`
      show()
    }
    const send:Parameters<typeof bindBrowserCanvasInput>[1]=input=>{
      const seen=environment,measurement=presented
      if(!seen||!measurement||!painted)return
      queue=queue.then(async()=>{
        if(closed)return
        if(!painted||presented!==measurement)throw Error("Wait for the Room browser's presented frame before typing")
        const page=await held.then(view=>view.page)
        const next=await page.inputRegion(page.frame(seen),region,input,measurement)
        // A navigation must receive its new frame before another key can act there.
        if(next.tabs.find(tab=>tab.tab_id===tabId)?.document_revision!==seen.tabs.find(tab=>tab.tab_id===tabId)?.document_revision)hide()
        environment=next
      }).catch(error=>{if(!closed){if(error instanceof RoomBrowserPresentationChanged){present(error.current);failure(error)}else retry(error)}})
    }
    let unbind=()=>{}
    void held.then(view=>view.page).then(page=>{if(!closed)unbind=bindBrowserCanvasInput(element,send,page.protocolVersion)}).catch(failure)
    const forwardClick=(event:MouseEvent,button?:"middle"|"right")=>{
      if(!event.isTrusted||!environment||!painted)return
      const bounds=element.parentElement!.getBoundingClientRect()
      if(!(bounds.width>0&&bounds.height>0))return
      const x=Math.floor((event.clientX-bounds.left)*region.viewport_width/bounds.width)
      const y=Math.floor((event.clientY-bounds.top)*region.viewport_height/bounds.height)
      if(x<0||y<0||x>=region.viewport_width||y>=region.viewport_height)return
      event.preventDefault();element.focus({preventScroll:true})
      send({kind:"click",x,y,...(button?{button}:{})})
    }
    const click=(event:MouseEvent)=>{forwardClick(event,event.button===2?"right":event.button===1?"middle":undefined)}
    const mousedown=(event:MouseEvent)=>{if(event.isTrusted&&event.button===1)event.preventDefault()}
    const auxclick=(event:MouseEvent)=>{if(event.button!==1)return;event.preventDefault();forwardClick(event,"middle")}
    const contextmenu=(event:MouseEvent)=>{event.preventDefault();forwardClick(event,"right")}
    element.addEventListener("click",click)
    element.addEventListener("mousedown",mousedown)
    element.addEventListener("auxclick",auxclick)
    element.addEventListener("contextmenu",contextmenu)
    const retry=(error:unknown)=>{
      if(closed||retryTimer!==undefined)return
      cycle++;hide();environment=null;presented=null;receivedFrame=null;failure(error)
      retryTimer=window.setTimeout(()=>{retryTimer=undefined;start(true)},retryDelayAfter(++failures))
    }
    const start=(recovering:boolean)=>{
      const attempt=++cycle
      const current=()=>!closed&&attempt===cycle
      opening=opening.then(async()=>{
        if(!current())return
        hide();environment=null;presented=null;receivedFrame=null
        const previous=stream;await previous?.close();if(stream===previous)stream=null
        if(!current())return
        const view=await held,page=await view.page
        const attachment=context.attachment(),observed=await page.read(),before=page.frame(observed)
        if(!current())return
        setNeedsActivation(observed.focused_tab_id!==tabId)
        if(observed.focused_tab_id!==tabId)throw Error("Show this Room Tab before opening its display")
        if(!current())return
        const next=await view.display(element,state=>{
          if(!current())return
          if(state.status!=="connected")hide()
          if(state.retry==="fresh_endpoint")retry(state.message)
          else if(state.status==="error"||state.status==="disconnected")failure(state.message)
        },size=>{
          if(!current())return
          receivedFrame=size
          if(environment){
            if(size.width*environment.viewport.desktop_pixel_height!==size.height*environment.viewport.desktop_pixel_width){hide();failure("The Room display size changed");return}
            show()
          }
        })
        stream=next
        if(!current()){await next.close();if(stream===next)stream=null;return}
        const measured=await page.presentation(region)
        if(!current())return
        if(!attachment||context.attachment()!==attachment||JSON.stringify(page.frame(measured.environment))!==JSON.stringify(before))throw Error("The Room display attachment or page changed while opening")
        if(recovering)receivedFrame=null
        present(measured)
      }).catch(error=>{if(current())retry(error)})
    }
    const activate=(event:MouseEvent)=>{
      if(!event.isTrusted||closed)return
      event.preventDefault()
      queue=queue.then(async()=>{
        if(closed)return
        const page=await held.then(view=>view.page)
        if(closed)return
        await page.activate()
        if(closed)return
        if(retryTimer!==undefined){window.clearTimeout(retryTimer);retryTimer=undefined}
        start(true)
      }).catch(error=>{if(!closed)retry(error)})
    }
    const button=showPage.current!;button.addEventListener("click",activate)
    start(false)

    return()=>{
      closed=true;cycle++;if(retryTimer!==undefined)window.clearTimeout(retryTimer);hide();unbind();element.removeEventListener("click",click);element.removeEventListener("mousedown",mousedown);element.removeEventListener("auxclick",auxclick);element.removeEventListener("contextmenu",contextmenu);button.removeEventListener("click",activate)
      void(async()=>{
        const view=await held.catch(error=>{failure(error);return null})
        if(!view)return
        // Retiring the view fences preparation immediately; it keeps its link while pending ownership settles.
        const closing=view.close()
        for(const result of await Promise.allSettled([queue,opening,closing]))if(result.status==="rejected")failure(result.reason)
      })()
    }
  },[host,kernelId,binding.session_id,binding.environment_id,tabId,region.generation,region.document_id,region.viewport_width,region.viewport_height,context])
  return <section data-room-bound-page data-room-session={binding.session_id} data-room-environment={binding.environment_id} style={{position:"relative",width:region.viewport_width,height:region.viewport_height,overflow:"hidden"}}><canvas ref={canvas} tabIndex={0} aria-label="Room browser page" style={{position:"absolute",display:"block",objectFit:"fill",visibility:"hidden"}} /><OpenArea ref={showPage} data-room-show-page hidden={!needsActivation} style={{position:"absolute",left:region.rect.x,top:region.rect.y}}>{runtimeCardCopy.popup_browser_region.show_page}</OpenArea></section>
})
