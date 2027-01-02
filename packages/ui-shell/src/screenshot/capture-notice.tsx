// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {createRoot, type Root} from "react-dom/client"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import {excludeCaptureNode} from './capture-exclusions.js'
function Notice({message,tone,bottom,hide}:{message:string;tone:'error'|'warning';bottom:string|undefined;hide:()=>void}) {
  return <div className="ds-toast-region" style={{bottom}} onKeyDown={(event) => event.stopPropagation()}>
    <div aria-label={tone==='error'?'Errors':'Capture notice'} aria-live={tone==='error'?'assertive':'polite'} aria-atomic="true">
      <div className="ds-toast" data-tone={tone}>
        <span className="ds-toast-message">{message}</span>
        <ToolbarButton label="Dismiss" className="ds-toast-close" onClick={hide}>×</ToolbarButton>
      </div>
    </div>
  </div>
}
// The host dialog owns the notice so it remains above an isolated App frame.
// It renders its own message: going through the global toast store would show the same failure twice.
export function captureNotice() {
  let element: HTMLDivElement|null=null,root: Root|null=null,timer: ReturnType<typeof setTimeout>|undefined,follow: ResizeObserver|undefined
  const hide=()=>{clearTimeout(timer);follow?.disconnect();root?.render(null)}
  return {
    show(parent: HTMLElement,notice: { readonly origin: "user-action"; readonly message: string },tone:'error'|'warning'='error') {
      if(!element) {
        element=document.createElement("div");element.dataset.screenshotOverlay="true"
        excludeCaptureNode(element)
        root=createRoot(element)
      }
      parent.append(element)
      const bar=document.querySelector(".prompt-bar")
      // It sits above the prompt bar, whose speaker, microphone and send buttons share this corner.
      const render=()=>{
        const box=bar?.getBoundingClientRect()
        root!.render(<Notice message={notice.message} tone={tone} bottom={box?.height ? `calc(${innerHeight-box.top}px + var(--density-gap))` : undefined} hide={hide} />)
      }
      follow?.disconnect()
      if(bar) {follow=new ResizeObserver(render);follow.observe(bar)}
      render()
      clearTimeout(timer);timer=setTimeout(hide,8000)
    },
    dispose() {clearTimeout(timer);follow?.disconnect();root?.unmount();element?.remove()},
  }
}
