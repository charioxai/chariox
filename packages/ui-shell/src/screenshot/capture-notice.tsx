// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {createRoot, type Root} from "react-dom/client"
import {excludeCaptureNode} from './capture-exclusions.js'
// The host dialog owns the notice so it remains above an isolated App frame.
// It renders its own message: going through the global toast store would show the same failure twice.
export function captureNotice() {
  let element: HTMLDivElement|null=null,root: Root|null=null,timer: ReturnType<typeof setTimeout>|undefined
  const hide=()=>{clearTimeout(timer);root?.render(null)}
  return {
    show(parent: HTMLElement,notice: { readonly origin: "user-action"; readonly message: string },tone:'error'|'warning'='error') {
      if(!element) {
        element=document.createElement("div");element.dataset.screenshotOverlay="true"
        excludeCaptureNode(element)
        root=createRoot(element)
      }
      parent.append(element)
      root!.render(
        <div className="ds-toast-region" onKeyDown={(event) => event.stopPropagation()}>
          <div aria-label={tone==='error'?'Errors':'Capture notice'} aria-live={tone==='error'?'assertive':'polite'} aria-atomic="true">
            <div className="ds-toast" data-tone={tone}>
              <span className="ds-toast-message">{notice.message}</span>
              <button type="button" className="ds-toast-close" aria-label="Dismiss" onClick={hide}>×</button>
            </div>
          </div>
        </div>,
      )
      clearTimeout(timer);timer=setTimeout(hide,8000)
    },
    dispose() {clearTimeout(timer);root?.unmount();element?.remove()},
  }
}
