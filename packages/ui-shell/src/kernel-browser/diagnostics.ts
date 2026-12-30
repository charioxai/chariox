// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {BrowserNetworkError,BrowserRequestError,BrowserMutationError,BrowserEdgeAuthError} from '@chariox/kernel-transport/errors'
// public failure classes only; never page text, URLs,
// request payloads or raw exceptions. These events are not UI error messages.
export type BrowserPageDiagnostic = {stage:string;reason:string;elapsed_ms:number;wire?:number;sequence?:number;duration_ms?:number;ended_ms?:number;detail?:string}
const exceptionNames=new Set(['TypeError','RangeError','ReferenceError','SyntaxError','HierarchyRequestError','IndexSizeError','InvalidCharacterError','WrongDocumentError','NoModificationAllowedError','InvalidStateError','NotFoundError','SecurityError','AbortError','DataError','EncodingError','NetworkError','TimeoutError'])
// Rows 1218, 1217: fixed ResizeRefusal messages from the kernel host map to exact public resize reasons
// instead of collapsing to local_transport_error. Never accept arbitrary text or private suffixes.
const resizeRefusalReasons:ReadonlyMap<string,string>=new Map([
 ['browser resize needs a viewport between 320x200 and 3840 per side (3840x2400 in area); adjust the browser area','browser_resize_viewport_bounds'],
 ['browser resize needs even width and height for video; round down to an even viewport size','browser_resize_even_dimensions'],
 ['browser resize target retired; refresh the browser view and try again','browser_resize_target_retired'],
 ['restore the browser window before resizing','browser_resize_window_not_normal'],
 ['browser window geometry unavailable; refresh the browser view and resize again','browser_resize_geometry_unavailable'],
 ['browser resize unavailable because the native window lease retired; refresh the browser view and resize again','browser_resize_window_lease_retired'],
])
// caught viewer failures need their shipped source point,
// never exception text, foreign URLs, arbitrary bundle names or private paths.
export function clientExceptionPosition(error:unknown,sourceUrl=import.meta.url):string|null {
 try {
  const source=new URL(sourceUrl)
  const file=source.pathname.split('/').at(-1)??''
  if(!/^terminal-os\.[a-f0-9]{16,64}\.js$/.test(file))return null
  const stack=(error as {stack?:unknown})?.stack
  if(typeof stack!=='string')return null
  const detail=error as {name?:unknown;message?:unknown}
  if(typeof detail.name!=='string'||typeof detail.message!=='string')return null
  const header=detail.name+(detail.message?': '+detail.message:'')
  if(!stack.startsWith(header+'\n'))return null
  const prefix=source.href+':'
  for(const line of stack.slice(header.length+1,header.length+1+16384).split('\n',17)){
   const at=line.indexOf(prefix)
   if(at<0)continue
   const point=/^([1-9][0-9]{0,5}):([1-9][0-9]{0,5})(?:\)|\s|$)/.exec(line.slice(at+prefix.length))
   if(point)return file+':'+point[1]+':'+point[2]
  }
 }catch{/* A malformed exception cannot break error presentation. */}
 return null
}
// Row 2089: the starts of the host's fixed sentences (browserUserMessages in kernel-browser-error-label.mjs).
const startRefusals:readonly (readonly [string,string])[]=[
 ['the browser cannot start because the program pivot_root is missing on this machine','browser_pivot_root_missing'],
 ['cannot use the unprivileged browser account','browser_account_unavailable'],
 ['browser confinement could not start because the kernel is already inside Bubblewrap','browser_confinement_nested'],
 ['browser confinement could not create a private mount namespace','browser_mount_not_permitted'],
 ['browser confinement could not prepare its private account directory','browser_ownership_not_permitted'],
 ['Linux denied browser confinement','browser_confinement_denied'],
 ['Linux does not permit an ordinary user the private area of the browser','browser_user_namespace_denied'],
 ['Linux permits no user namespaces on this machine','browser_user_namespaces_disabled'],
 ['the browser namespace probe did not complete successfully','browser_confinement_check_failed'],
 ['the browser namespace launcher is unavailable','browser_launcher_missing'],
]
export function browserFailureReason(error:unknown):string {
 // classify first-party transport errors without forwarding
 // their request path, payload, cause or arbitrary response text.
 if(error instanceof BrowserNetworkError)return 'cloud_network_unavailable'
 if(error instanceof BrowserEdgeAuthError)return error.accessDenied?'cloud_access_denied':'cloud_sign_in_required'
 if(error instanceof BrowserRequestError||error instanceof BrowserMutationError)return Number.isInteger(error.status)&&error.status>=400&&error.status<=599?'cloud_request_http_'+error.status:'cloud_request_failed'
 const message=error instanceof Error?error.message:typeof error==='string'?error:''
 // the host emits only public reason tokens and source basenames.
 // Pull that bounded suffix out of the Rust/local-transport/relay wrappers. A timeout joins its callers' positions with " < ".
 const clean=message.replace(/(?: \(code=[a-z_]+(?: retryable=(?:true|false))?\))+$/,'')
 if(clean==='Watching, reconnecting or retired tab; input stays with the current controller.')return 'browser_view_retired'
 if(clean==='resize acknowledgement differed')return 'resize_acknowledgement_mismatch'
 const resizeRefusal=resizeRefusalReasons.get(clean)??resizeRefusalReasons.get(/\bfailed with kernel_browser_failed: (.+)$/.exec(clean)?.[1]??'')
 if(resizeRefusal)return resizeRefusal
 const host=/\bMD-2: browser operation failed: ([A-Za-z0-9_ .:-]{1,256})$/.exec(clean)?.[1]
  ?? /\bMD-2: host browser operation failed; refresh state or check host browser readiness \(([A-Za-z0-9_ .:<-]{1,256})\)$/.exec(clean)?.[1]
 if(host)return host
 if(/\bMP-11: stale mirror input epoch\b/.test(clean))return 'input_epoch_stale'
 if(/\bdisplay disabled\b/.test(clean))return 'protected_video_disabled'
 // The kernel's browser host sends these with its "MP-08: " tracker prefix; accept them with or without it.
 const lostMatch=/\bfailed with browser_unavailable: (?:MP-08: )?(?:the browser was lost and restarts after a short wait|browser disconnected; interrupted action was not replayed)(?: \(cause=(browser_[a-z0-9_]+)(?:: [^)\n]*)?\))?$/.exec(clean)
 if(lostMatch)return lostMatch[1]??'browser_restarting'
 // Row 2089: the machine says before the start what keeps its browser from starting.
 const refused=/\bfailed with kernel_browser_failed: (?:MP-08: )?(.+)$/.exec(clean)?.[1]??''
 for(const [start,reason] of startRefusals)if(refused.startsWith(start))return reason
 const fence=/\bfailed with (?:kernel_browser_failed: )?(browser_(?:unavailable|macos_keychain_waiting|action_cancelled|navigation_invalid|navigation_failed|tab_close_failed|target_not_found|tab_limit|action_timeout|wait_timeout|executable_missing|executable_permission_denied|launch_failed|root_user_unsupported|sandbox_unavailable|namespace_permission_denied|user_namespaces_disabled|display_unavailable|profile_in_use)|stale_document_reference):/.exec(clean)?.[1]
 if(fence)return fence
 if(/\bfailed:\s*browser_macos_keychain_waiting:/.test(clean))return 'browser_macos_keychain_waiting'
 if(/could not locate a trusted Node\.js executable|\bCHARIOX_NODE_BIN\b/i.test(clean))return 'browser_runtime_node_missing'
 if(/browser controller script.*not found|\bCHARIOX_BROWSER_CONTROLLER_SCRIPT\b/i.test(clean))return 'browser_controller_missing'
 const admission=/\bfailed with (user_domain_(?:foreign_owner|stale_epoch|stale_reference|not_granted|sensitive_requires_focus)):/.exec(clean)?.[1]
 if(admission)return admission
 if (/^[a-z_]{1,64}$/.test(message)) return message
 if (/^MP-(?:08|10|11): [a-zA-Z0-9 /_()-]{1,160}$/.test(message)) return message
 // The mirrors' fixed base and packet refusals, which they now throw without a tracker prefix.
 if (/^(?:stale or foreign mirror|foreign mirror packet|mirror lost base)$/.test(message)) return message
 // The mirrors' and regions' fixed closed messages, which they also throw without a tracker prefix now.
 if (/^(?:mirror closed(?: during (?:navigation|validation|transfer))?|region surface retired|region closed before its input was sent)$/.test(message)) return message
 if (/^Browser (?:display|input|mirror) [a-zA-Z ]{1,80}$/.test(message)) return message
 // The display pump's retirement wording and the presenter's frame refusal are fixed templates.
 if (/^MD-DISPLAY: (?:push pump (?:stopped|failed|unavailable)|invalid geometry\/binding)$/.test(message)) return message
 if(message==='kernel request timed out')return message
 const code=(error as {code?:unknown})?.code
 if(typeof code==='string'&&/^[a-z_]{1,64}$/.test(code))return code
 // DOM exceptions can come from the sandbox's realm and fail instanceof Error.
 // Their fixed class is useful; their descriptions can contain page values.
 const name=(error as {name?:unknown})?.name
 if(typeof name==='string'&&exceptionNames.has(name)){const position=clientExceptionPosition(error);return name+(position?' '+position:'')}
 return 'unclassified_error'
}
// A transport failure's own wording, only for the fixed templates the kernel's controller transport produces; the
// method, timeout and source position are re-emitted from validated captures. Anything else is redacted whole.
const transportPrefix='local transport kernel_browser failed: browser controller '
const transportMethod='host(?:\\.[a-z][a-z0-9_]{1,31}){1,3}'
const transportTimeout=new RegExp('^(`?)('+transportMethod+')\\1 timed out after (\\d{1,9})ms$')
const transportFailed=new RegExp('^('+transportMethod+') failed with kernel_browser_failed: kernel request timed out(?: at ([a-z0-9_-]{1,48}\\.mjs:\\d{1,6}:\\d{1,6}))?$')
function errorObjectMessage(error:unknown):string {
 if(error instanceof Error)return error.message
 if(error&&typeof error==='object'){
  try {
   const message=(error as {message?:unknown}).message
   if(typeof message==='string')return message
  }catch{/* Cross-realm error getters cannot break classification. */}
 }
 return ''
}
export function browserFailureDetail(error:unknown):string|null {
 const raw=errorObjectMessage(error)
 const message=raw?raw.replace(/ \(code=[a-z_]+(?: retryable=(?:true|false))?\)$/,''):''
 if(!message.startsWith(transportPrefix)||message.length>512)return null
 const rest=message.slice(transportPrefix.length)
 const timeout=transportTimeout.exec(rest)
 if(timeout)return transportPrefix+'`'+timeout[2]+'` timed out after '+timeout[3]+'ms'
 const failed=transportFailed.exec(rest)
 return failed?transportPrefix+failed[1]+' failed with kernel_browser_failed: kernel request timed out'+(failed[2]?' at '+failed[2]:''):null
}
// A renderer that is busy parsing answers late, not wrongly: callers defer and retry instead of reporting a failure.
export function busyRendererFailure(error:unknown):boolean {
 const message=typeof error==='string'?error:errorObjectMessage(error)
 return /browser_cdp_timeout|kernel request timed out|browser controller `?host(?:\.[a-z][a-z0-9_]{1,31}){1,3}`? timed out after \d{1,9}ms/.test(message)
}
/** Verbose per-frame browser diagnostic trace lines are off unless a developer opts in (`localStorage.setItem("chariox.debug.browser-diagnostic", "1")`); Mirror v2 otherwise emits hundreds of apply_* lines per second. */
export const browserDiagnosticTraceStorageKey = "chariox.debug.browser-diagnostic"
function browserDiagnosticTraceEnabled(view?: (Window & typeof globalThis) | null): boolean {
  try {
    return (view?.localStorage ?? globalThis.localStorage)?.getItem(browserDiagnosticTraceStorageKey) === "1"
  } catch { return false }
}
export function emitBrowserDiagnostic(container:HTMLElement,event:BrowserPageDiagnostic):void {
 const view=container.ownerDocument?.defaultView
 try {
  if(view&&typeof view.CustomEvent==='function'){
   container.dispatchEvent(new view.CustomEvent('chariox-browser-diagnostic',{detail:event,bubbles:true}))
  }
 }catch{/* Diagnostic event dispatch cannot break caller error handling. */}
 if(browserDiagnosticTraceEnabled(view)) console.debug('browser-diagnostic',JSON.stringify(event))
}

/** Row 548: the kernel lost its browser and keeps starting it again (a launch that failed, a display that was not there yet, a pipe that closed):
 * to the person that is a restart, whichever attempt they happen to read. */
export const browserBeingRestarted = (reason: string): boolean => /\bbrowser_(?:restarting|launch_failed|display_unavailable|cdp_(?:disconnected|oversized_event|backpressure|pipe_closed)|crashed_[a-z0-9_]+|killed_sigkill|terminated_sigterm|exited_[a-z0-9_]+|dbus_disconnected|x11_disconnected|process_gone)\b/.test(reason)
