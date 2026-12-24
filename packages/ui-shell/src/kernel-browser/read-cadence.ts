// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Keep one read credit and stop scheduling while the document is hidden.
 * Gestures and visibility resume refresh immediately; unchanged paint backs off. */
export function browserReadCadence(document?: Document) {
  let delay=250,closed=false,woken=false,interrupted=false,timer:ReturnType<typeof setTimeout>|undefined,resolve:(()=>void)|undefined
  const view=document?.defaultView
  const clear=()=>{if(timer!==undefined){clearTimeout(timer);timer=undefined}}
  // A wake during a read is kept: that read may predate the input, so the next one starts at once.
  const wake=()=>{if(closed||document?.visibilityState==="hidden")return;delay=250;clear();if(resolve){const done=resolve;resolve=undefined;done()}else woken=true}
  const interrupt=()=>{if(closed)return;interrupted=true;clear();if(resolve){const done=resolve;resolve=undefined;done()}}
  const visibility=()=>{if(document?.visibilityState==="hidden"){woken=false;clear()}else wake()}
  document?.addEventListener("visibilitychange",visibility)
  view?.addEventListener("online",wake)
  return {
    wake,
    interrupt,
    async pause(changed:boolean,limit=Infinity) {
      if(closed)return
      delay=Math.min(limit,changed?250:Math.min(8000,delay*2))
      if(woken&&document?.visibilityState!=="hidden"){woken=false;return}
      woken=false
      interrupted=false
      do {await new Promise<void>(done=>{clear();const prev=resolve;resolve=done;prev?.();if(closed||interrupted){resolve=undefined;done()}else if(document?.visibilityState!=="hidden")timer=setTimeout(()=>{timer=undefined;const next=resolve;resolve=undefined;next?.()},delay)})} while(!closed&&!interrupted&&document?.visibilityState==="hidden")
    },
    close(){closed=true;woken=false;interrupted=true;clear();const done=resolve;resolve=undefined;done?.();document?.removeEventListener("visibilitychange",visibility);view?.removeEventListener("online",wake)},
  }
}
