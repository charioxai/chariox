// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const browserUserMessages = Object.freeze({
 account: 'MP-08: cannot use the unprivileged browser account. Check that useradd and getent are installed and that chariox-browser is a locked system account, then retry',
 nested: 'MP-08: browser confinement could not start because the kernel is already inside Bubblewrap (nested confinement). For a drill, ask the host operator to start a dedicated drill kernel as a host service with its own Chariox home, or use a dedicated lab machine',
 namespaceCapability: 'MP-08: browser confinement could not create a private mount namespace. The root kernel service lacks effective CAP_SYS_ADMIN. Ask the host operator to check the service configuration or use a dedicated lab machine',
 ownershipCapability: 'MP-08: browser confinement could not prepare its private account directory. The root kernel service lacks effective CAP_CHOWN. Ask the host operator to check the service configuration or use a dedicated lab machine',
 host: 'MP-08: Linux denied browser confinement. Ask the host operator to check AppArmor, user namespace policy and the kernel service capabilities, then retry',
 ordinary: 'MP-08: Linux does not permit an ordinary user the private area of the browser on this machine. Run the Chariox Setup on it again, then retry',
 userNamespacesDisabled: 'MP-08: Linux permits no user namespaces on this machine (user.max_user_namespaces=0). Raise user.max_user_namespaces above 0, then retry',
 probe: 'MP-08: the browser namespace probe did not complete successfully. Ask the host operator to check the service configuration and the Bubblewrap and util-linux installation, then retry',
 pivot: 'MP-08: the browser cannot start because the program pivot_root is missing on this machine. Install the package that has it (util-linux, on Ubuntu 26.04 util-linux-extra), then retry',
 launcher: 'MP-08: the browser namespace launcher is unavailable. Install util-linux or repair the Chariox host installation, then retry',
});
/** A Computer screen without H.264 is encoded by the Python video library; the person can act on either half of this. */
export const videoLibraryMissing='This screen cannot be shown while H.264 video is off, because this machine has no Python video library. Turn H.264 video back on in Settings > Apps > Browser, or install the library on this machine (python3 -m pip install av)';
// MP-11: opt-in diagnostics identify public code, never exception/page values.
const names=new Set(['Error','TypeError','RangeError','ReferenceError','SyntaxError']);
const files=new Set(['linux-owned-desktop.mjs','native-keyboard-channel.mjs','kernel-browser-host.mjs','kernel-browser-process.mjs','kernel-browser-owned-display.mjs','kernel-browser-linux.mjs','kernel-browser-display.mjs','kernel-browser-motion.mjs','kernel-browser-native.mjs','kernel-browser-native-worker.mjs','kernel-browser-native-pipe.mjs','kernel-browser-native-credit.mjs','kernel-browser-refiner.mjs','kernel-browser-pixels.mjs','kernel-browser-pixel-worker.mjs','kernel-browser-display-capture.mjs','kernel-browser-display-credit.mjs','browser-controller-cdp.mjs','browser-controller-actions.mjs','browser-controller-compatibility.mjs','kernel-browser-mirror2.mjs','native-computer.mjs','browser-protection-regions.mjs']);
// MP-08/MP-10/MP-11: region adapters are public source positions, not page exception text.
for(const file of ['kernel-browser-app-sound.mjs','kernel-browser-audio.mjs','kernel-browser-resize.mjs','kernel-browser-display-document.mjs','kernel-browser-mirror2-frames.mjs','kernel-browser-input.mjs','kernel-browser-page-display.mjs','kernel-browser-visible-page.mjs','kernel-browser-popup-evidence.mjs','browser-controller-notes.mjs','kernel-browser-window-region.mjs','kernel-browser-window-display.mjs','kernel-browser-display-regions.mjs','kernel-browser-screencast-region.mjs','kernel-browser-direct-video.mjs','kernel-browser-chrome-window.mjs','kernel-browser-native-viewport.mjs','kernel-browser-native-readback.mjs','kernel-browser-native-windows.mjs','kernel-browser-webcodecs.mjs','browser-focus-world.mjs','browser-controller-frames.mjs','browser-controller-snapshot.mjs','browser-controller-input.mjs','kernel-browser-input-queue.mjs','kernel-browser-mirror.mjs','kernel-browser-mirror2-closed.mjs','kernel-browser-mirror2-css.mjs','kernel-browser-mirror2-regions.mjs','kernel-browser-native-tab-state.mjs','kernel-browser-tab-groups.mjs'])files.add(file);
const codes=new Set(['browser_memory_pressure','browser_renderer_crashed','ENOENT','EACCES','EINVAL','EPIPE','ETIMEDOUT','ERR_BUFFER_OUT_OF_BOUNDS','ERR_OUT_OF_RANGE','browser_cdp_timeout','browser_macos_keychain_waiting','browser_cdp_command_failed','browser_cdp_disconnected','NATIVE_PROTECTION_CHANGED','NATIVE_VALUE_ERROR','NATIVE_HELPER_TIMEOUT','NATIVE_DEPENDENCY_MISSING','NATIVE_FILE_MISSING','NATIVE_OS_ERROR','NATIVE_OUTPUT_LIMIT','browser_cdp_socket_error','browser_target_not_found','browser_connection_changed','browser_cdp_response_too_large','browser_action_cancelled','browser_namespace_permission_denied','browser_user_namespaces_disabled','browser_policy_mount_denied','browser_sandbox_unavailable','browser_display_unavailable','browser_executable_missing','browser_executable_permission_denied','browser_launch_failed','browser_disk_full','browser_out_of_memory','browser_profile_locked','browser_startup_timeout','browser_navigation_failed','browser_navigation_identity_missing','browser_action_timeout','browser_action_failed','browser_action_invalid','browser_wait_timeout','browser_wait_invalid','stale_element_reference','stale_document_reference','ENOSPC','EMFILE','ENOMEM']);
// MP-11: closed public codes declared by the shipped controller adapters; no caller-defined code passthrough.
for(const code of 'browser_action_cancelled browser_action_failed browser_action_invalid browser_action_timeout browser_artifact_invalid browser_artifact_unavailable browser_attach_failed browser_audio_limit browser_audio_unavailable browser_capture_empty browser_capture_failed browser_capture_too_long browser_cdp_command_failed browser_cdp_disconnected browser_cdp_socket_error browser_cdp_timeout browser_connection_changed browser_controller_internal browser_cookie_writer_fence_busy browser_cookie_writer_fence_timeout browser_debugger_endpoint_unsafe browser_debugger_invalid browser_debugger_unavailable browser_dialog_invalid browser_document_identity_missing browser_download_invalid browser_download_low_disk browser_download_not_active browser_download_unavailable browser_download_unconfigured browser_event_capacity_invalid browser_event_cursor_invalid browser_event_limit_invalid browser_history_action_invalid browser_history_timeout browser_history_unavailable browser_navigation_failed browser_navigation_identity_missing browser_navigation_invalid browser_observation_redacted browser_permission_invalid browser_permission_origin_denied browser_secret_input_exception browser_secret_target_changed browser_secret_target_not_focusable browser_secret_target_not_masked browser_snapshot_invalid browser_submit_failed browser_tab_action_invalid browser_tab_close_failed browser_target_not_found browser_unavailable browser_upload_denied browser_upload_invalid browser_upload_staging_unavailable browser_viewport_invalid browser_wait_invalid browser_wait_timeout invalid_request navigated resync snapshot_frame_limit stale_browser_generation stale_document_reference stale_element_reference viewport_apply_failed'.split(' '))codes.add(code);
// MP-08/MP-10/MP-11: host-only UserDomainRefusal already admits exactly these policy reasons.
for(const reason of ['foreign_owner','stale_epoch','stale_reference','not_granted','sensitive_requires_focus'])codes.add('user_domain_'+reason);
for(const code of ['note_shadow_root_limit','note_text_limit'])codes.add(code);
for(const suffix of ['type_error','reference_error','range_error','syntax_error','dom_exception','exception','result_unavailable'])codes.add('note_observer_'+suffix);
const methods=new Set(['Page.captureScreenshot','Page.getFrameTree','Page.getLayoutMetrics','Runtime.evaluate','Runtime.callFunctionOn','DOM.resolveNode','CSS.enable','DOMSnapshot.captureSnapshot','Page.navigate','Page.createIsolatedWorld','Target.activateTarget','Target.attachToTarget','Browser.getVersion','Input.dispatchKeyEvent','Input.dispatchMouseEvent','Input.insertText','Emulation.setFocusEmulationEnabled','Emulation.setDeviceMetricsOverride','Emulation.clearDeviceMetricsOverride','Emulation.setScrollbarsHidden','Target.getTargetInfo','Target.getTargets','Page.enable','Page.bringToFront','Runtime.enable','Runtime.releaseObject','DOM.enable','DOM.getDocument','CSS.disable','Page.addScriptToEvaluateOnNewDocument','Page.setLifecycleEventsEnabled','Page.reload','Extensions.loadUnpacked']);
const navigationReasons=new Set(['ERR_NAME_NOT_RESOLVED','ERR_CONNECTION_REFUSED','ERR_CONNECTION_TIMED_OUT','ERR_TIMED_OUT','ERR_CERT_COMMON_NAME_INVALID','ERR_CERT_DATE_INVALID','ERR_CERT_AUTHORITY_INVALID','ERR_ABORTED','ERR_INTERNET_DISCONNECTED','ERR_NETWORK_CHANGED','ERR_BLOCKED_BY_ADMINISTRATOR','ERR_BLOCKED_BY_CLIENT','ERR_INVALID_URL']);
const cdpReasons=new Map([['Target closed','target_closed'],['Cannot find context with specified id','execution_context_retired'],['Cannot find execution context with given id','execution_context_retired'],['Could not find node with given id','node_retired'],['No node with given id found','node_retired'],['Session with given id not found','cdp_session_retired'],['File path cannot be resolved.','extension_path_unresolvable'],['File path cannot be resolved','extension_path_unresolvable'],["'Extensions.loadUnpacked' wasn't found",'extensions_domain_unavailable'],['Method not found','cdp_method_not_found'],['Failed to load extension.','extension_load_failed'],['Failed to load extension','extension_load_failed']]);
// MP-11: classify only our fixed isolated-observer refusals; never print a
// CDP exception description, page exception, input value or private path.
const observerReasons=new Set(['protected_input_ancestor','stale_node','frame_unavailable','transformed_frame','element_required','invisible_node','occluded_node','offscreen_node','changed_live_target','unavailable_native_text_focus','focus_redirected','control_unavailable','protected_control','control_state_refused','invalid_selection','selection_intersects_protected_content','frame_required','observer_exception']);
export function mirrorExceptionReason(description) {
 const first=typeof description==='string'?description.split('\n',1)[0]:'';
 const reason=/^Error: mirror2 ([a-z ]+)$/.exec(first)?.[1].replaceAll(' ','_');
 return observerReasons.has(reason)?reason:'observer_exception';
}
const fixedReasons=new Map([
 ['MP-11: native region lease retired','native_region_lease_retired'],
 ['MP-11: region lease retired','native_region_lease_retired'],
 ['MP-11: native region attestation geometry','native_region_attestation_geometry'],
 ['MP-11: native region attestation masked','native_region_attestation_masked'],
 ['MP-11: native region attestation mismatch','native_region_attestation_mismatch'],
 ['MP-08: native region readback unavailable','native_region_readback_unavailable'],
 ['MP-11: invalid native window region','native_region_invalid'],
 ['MP-11: invalid native auxiliary region','native_auxiliary_region_invalid'],
 ['MP-11: native region crosses surface boundary','native_region_boundary_refused'],
 ['MP-11: admitted region lease required','native_region_lease_required'],
 ['MP-11: native window inventory lease','native_window_inventory_retired'],
 ['MP-11: native window inventory unavailable','native_window_inventory_unavailable'],
 ['MP-11: native window inventory binding','native_window_inventory_retired'],
 ['MP-11: native page origin unavailable','native_page_origin_unavailable'],
 ['MP-11: native page origin differed','native_page_origin_differed'],
 ['browser resize unavailable because the native window lease retired; refresh the browser view and resize again','native_window_inventory_retired'],
 ['browser resize needs a viewport between 320x200 and 3840 per side (3840x2400 in area); adjust the browser area','browser_resize_viewport_bounds'],
 ['browser resize needs even width and height for video; round down to an even viewport size','browser_resize_even_dimensions'],
 ['browser resize target retired; refresh the browser view and try again','browser_resize_target_retired'],
 ['restore the browser window before resizing','browser_resize_window_not_normal'],
 ['browser window geometry unavailable; refresh the browser view and resize again','browser_resize_geometry_unavailable'],
 ['MP-08: region video needs the browser\'s own display','region_video_no_display'],
 ['MP-08: region video portable encoder unavailable','region_video_no_display'],
 ['MP-08: region video encoder not ready','region_video_not_ready'],
 ['MP-08: tab video needs H.264, which is off on this machine','tab_video_h264_off'],
 ['MP-11: native keys held; release desktop input first','native_keys_held'],
 ['MP-08: physical key channel unavailable (Pillow missing)','native_keyboard_pillow_missing'],
 ['MP-08: physical key channel unavailable (Xlib missing)','native_keyboard_xlib_missing'],
 ['MP-08: physical key channel unavailable','native_keyboard_unavailable'],
 ['MP-08: physical key readiness timeout','native_keyboard_readiness_timeout'],
 ['MP-08: physical key channel refused input','native_keyboard_input_refused'],
 ['MP-08: physical key channel ended','native_keyboard_channel_ended'],
 ['MP-08: physical key channel busy','native_keyboard_busy'],

 ['MP-08: desktop readiness timeout','desktop_readiness_timeout'],
 ['MP-08: desktop child exited before readiness','desktop_child_exited_before_readiness'],
 ['MP-08: desktop executable unavailable','desktop_executable_unavailable'],
 ['MP-08: owned desktop unavailable; explicitly stop/start','desktop_unavailable'],
 ['MP-08: AT-SPI bus configuration unavailable','desktop_at_spi_configuration_unavailable'],
 ['MP-08: owned display keymap unavailable','desktop_keymap_unavailable'],
 ['MD-N2: shadow root limit reached','note_shadow_root_limit'],
 ['MD-N2: page text limit reached','note_text_limit'],
 ['MD-N2: observed target/document required','note_reference_required'],
 ['MD-N2: invalid quote','note_quote_invalid'],
 ['MD-N2: stale document; refresh tab','note_document_stale'],
 ['MD-N2: isolated world unavailable','note_world_unavailable'],
 ['MD-N2: isolated observer unavailable','note_observer_unavailable'],
 ['MD-N2: selection observation failed','note_selection_unavailable'],
 ['MD-N2: frame changed during capture','note_frame_changed'],
 ['MD-N2: document changed during capture','note_document_changed'],
 ['MD-N2: isolated frame geometry unavailable','note_frame_geometry_unavailable'],
 ['MD-N2: frame geometry unavailable','note_frame_geometry_unavailable'],
 ['MP-11: stale or foreign mirror','mirror_subscription_retired'],
 ['MP-11: stale mirror document','mirror_document_stale'],
 ['MP-11: stale mirror protection policy or subscription','mirror_policy_stale'],
 ['MP-11: stale mirror protection policy','mirror_policy_stale'],
 ['MP-11: mirror isolated world unavailable','mirror_world_unavailable'],
 ['MP-11: mirror observer unavailable','mirror_observer_unavailable'],
 ['MP-11: frame observer unavailable','mirror_frame_observer_unavailable'],
 ['MP-11: mirror observation unavailable','mirror_observation_unavailable'],
 ['MP-11: closed-root frame snapshot unavailable','mirror_frame_snapshot_unavailable'],
 ...Object.values(browserUserMessages).map(message=>[message,'browser_user_unavailable']),
 ['MD-2: install native Chromium or set CHARIOX_KERNEL_BROWSER_EXECUTABLE','browser_executable_unavailable'],
 ['MD-2: browser profile is already owned by a live process','browser_profile_in_use'],
 ['MD-2: host tab limit reached','browser_tab_limit'],
 ['MD-2: frame exceeds limit','browser_frame_limit'],
 ['MD-2: frame subscription limit reached','browser_subscription_limit'],
 ['MD-2: browser keepalive window unavailable','browser_keepalive_unavailable'],
 ['MD-2: browser tab registry is unreadable; preserve it for recovery','browser_registry_unreadable'],
 ['MD-2: invalid browser tab registry','browser_registry_invalid'],
 ['MD-2: unsupported browser operation','browser_operation_unsupported'],
 ['MD-2: unsupported host method','browser_method_unsupported'],
 ['MD-2: sandboxed host Chromium did not become ready (check executable, display and profile ownership)','browser_launch_failed'],
 ['MP-11: changed mirror input target','input_target_changed'],
 ['MP-11: stale mirror input document','input_document_stale'],
 ['MP-11: stale mirror input epoch','input_epoch_stale'],
 ['MP-11: stale mirror protection policy or admitted input','input_policy_stale'],
 ['MP-11: unavailable native text focus','input_focus_unavailable'],
 ["MP-11: extensions are the person's own; an agent cannot open the Web Store or chrome://extensions or act on them",'extension_management_not_granted'],
 ['MP-11: unexpected kernel tab-groups extension id','tab_groups_extension_id_mismatch'],
]);
for(const name of ['bwrap','Xvfb','dbus-daemon','openbox','setxkbmap'])fixedReasons.set(`MP-08: owned desktop prerequisite unavailable (${name})`,'desktop_prerequisite_'+name.toLowerCase().replaceAll('-','_')+'_unavailable');
// Worker stages come from the shipped native executable; admit exact public labels only.
const nativeStages=new Set('native_codec_unavailable native_codec_incompatible x_extensions desktop_geometry window_tree_bound window_ambiguous window_not_found window_retired composite_redirect composite_pixmap native_admission native_pool_metadata native_pool_owner native_packet_root native_root_owner native_capture_unavailable native_window_retired native_config native_config_pipe native_config_bound'.split(' '));
// MIRROR-ROBUST-STALE-REF: navigation and teardown races the viewer answers by rebinding are not host errors;
// a binding that is really stale shows as the viewer failing to follow, never as one of these.
const races=new Set(['region_retired','display_suspended','display_retired']);
export function hostErrorLabel(error) {
 if(error?.race==='region_excluded')return 'region_subscribe_excluded';
 if(error?.race==='deferred_tab')return 'deferred_tab_prefetch';
 if(races.has(error?.race))return 'navigation_race '+error.race;
 if(error?.code==='user_domain_stale_reference'||error?.code==='user_domain_stale_epoch')return 'navigation_race '+error.code;
 if(error?.code==='stale_document_reference')return 'navigation_race stale_document';
 const name=names.has(error?.name)?error.name:'Error';
 const known=typeof error?.stack==='string'?[...error.stack.matchAll(/\/([a-z0-9-]+\.mjs):(\d{1,5}):(\d{1,5})/g)].filter(m=>files.has(m[1])):[];
 // A timeout fires from a timer inside the CDP client: the waiting caller is the first position after it.
 const timeoutLike=error?.code==='browser_cdp_timeout'||error?.code==='browser_macos_keychain_waiting';
 const callers=timeoutLike?known.filter(m=>m[1]!=='browser-controller-cdp.mjs').slice(0,3):[];
 const frames=callers.length?callers:known.slice(0,1),frame=frames[0];
 const description=typeof error?.message==='string'?error.message:'';
 const command=error?.code==='browser_cdp_command_failed'?/^([A-Za-z.]+): (.*)$/.exec(description):null;
 const method=timeoutLike?/^browser CDP method ([A-Za-z.]+) timed out after [0-9]+ms$/.exec(description)?.[1]:command?.[1];
 const desktopExit=/^MP-08: desktop failed to become ready \((bwrap|Xvfb|dbus-daemon|openbox), exit ([0-9]{1,3}|signal)\)$/.exec(description);
 const navigation=error?.code==='browser_navigation_failed'?/^browser navigation failed: net::([A-Z_]+)$/.exec(description)?.[1]:null;
 return 'host_error '+name+(codes.has(error?.code)?' '+error.code:'')+(method&&methods.has(method)?' '+method:'')+(command&&cdpReasons.has(command[2])?' '+cdpReasons.get(command[2]):'')+(navigation&&navigationReasons.has(navigation)?' net::'+navigation:'')+(observerReasons.has(error?.mirrorReason)?' '+error.mirrorReason:'')+(desktopExit?' desktop_'+desktopExit[1].toLowerCase().replaceAll('-','_')+'_failed_to_start':'')+(codes.has(error?.code)&&/^note_observer_/.test(error.code)&&Number.isSafeInteger(error?.noteObserverLine)&&error.noteObserverLine>0&&error.noteObserverLine<=256?' note_observer:'+error.noteObserverLine:'')+(nativeStages.has(error?.nativeStage)?' native_worker_'+error.nativeStage:'')+(fixedReasons.has(error?.message)?' '+fixedReasons.get(error.message):'')+(frame?' '+frames.map(m=>m[1]+':'+m[2]+':'+m[3]).join(' < '):'');
}

// Row 2089 / 2480: what keeps a browser from starting until someone changes this machine. The Browser window names each of them
// (browserFailureReason and browserCannotStart in packages/ui-shell); a new sentence above needs its words there.
const lastingStartFailures=new Set([
 'browser_user_unavailable','browser_executable_unavailable','browser_executable_missing',
 'browser_executable_permission_denied','browser_sandbox_unavailable',
 'browser_namespace_permission_denied','browser_user_namespaces_disabled','browser_policy_mount_denied',
 'desktop_prerequisite_bwrap_unavailable','desktop_prerequisite_xvfb_unavailable',
 'desktop_prerequisite_dbus_daemon_unavailable','desktop_prerequisite_openbox_unavailable',
 'desktop_prerequisite_setxkbmap_unavailable','desktop_executable_unavailable',
 'native_keyboard_pillow_missing','native_keyboard_xlib_missing',
]);
export const machineCannotStart=error=>lastingStartFailures.has(fixedReasons.get(error?.message))||lastingStartFailures.has(error?.code);

// MP-08/MP-10/MP-11: shared public reply and log classifier. Exception messages,
// CDP descriptions, arguments and private path prefixes never cross this boundary.
// Keep kernel_browser_failed as the outer code; no serialized contract changes.
// Existing Web clients match this sentence when retrying a read; append the cause.
export function hostFailureMessage(error) {
 if(error?.message===videoLibraryMissing)return error.message;
 if(fixedReasons.get(error?.message)==='browser_user_unavailable')return error.message;
 const label=hostErrorLabel(error);
 return 'MD-2: host browser operation failed; refresh state or check host browser readiness ('+(label.startsWith('host_error ')?label.slice('host_error '.length):label)+')';
}

// MP-08/MP-10/MP-11: classify bounded startup stderr; never expose its text,
// executable/profile paths, URLs or environment. Unknown output stays generic. The class is the
// whole diagnosis the agent and the kernel log get: missing_binary, sandbox_denied, display_unavailable,
// disk_full, out_of_memory, profile_locked, timeout or unknown (browser_launch_failed).
export function browserLaunchFailureReason(stderr, spawnCode, startupCode) {
 if(spawnCode==='ENOENT')return 'browser_executable_missing';
 if(spawnCode==='EACCES')return 'browser_executable_permission_denied';
 if(spawnCode==='ENOSPC')return 'browser_disk_full';
 if(spawnCode==='ENOMEM')return 'browser_out_of_memory';
 const text=typeof stderr==='string'?stderr.slice(0,8192):'';
 if(/unshare: (?:write failed \/proc\/self\/(?:uid|gid)_map: Operation not permitted|unshare failed: Operation not permitted)/.test(text))return 'browser_namespace_permission_denied';
 if(/unshare: unshare failed: No space left on device/i.test(text))return 'browser_user_namespaces_disabled';
 if(/mount: \/etc: (?:permission denied|must be superuser)/.test(text))return 'browser_policy_mount_denied';
 if(/No usable sandbox|Failed to move to new namespace.*Operation not permitted/.test(text))return 'browser_sandbox_unavailable';
 if(/Missing X server or \$DISPLAY|cannot open display|Unable to open X display/.test(text))return 'browser_display_unavailable';
 if(/error while loading shared libraries|cannot open shared object file/.test(text))return 'browser_executable_missing';
 if(/No space left on device/.test(text))return 'browser_disk_full';
 if(/Cannot allocate memory|out of memory|std::bad_alloc/i.test(text))return 'browser_out_of_memory';
 if(/profile appears to be in use|ProcessSingleton|SingletonLock/.test(text))return 'browser_profile_locked';
 if(startupCode==='browser_macos_keychain_waiting')return 'browser_macos_keychain_waiting';
 if(startupCode==='browser_cdp_timeout')return 'browser_startup_timeout';
 return 'browser_launch_failed';
}

const SIGNAL_NAMES=new Map([[1,'SIGHUP'],[2,'SIGINT'],[3,'SIGQUIT'],[4,'SIGILL'],[5,'SIGTRAP'],[6,'SIGABRT'],[7,'SIGBUS'],[8,'SIGFPE'],[9,'SIGKILL'],[11,'SIGSEGV'],[13,'SIGPIPE'],[14,'SIGALRM'],[15,'SIGTERM'],[31,'SIGSYS']]);
const SIGNAL_CAUSES=new Map([['SIGSEGV','browser_crashed_sigsegv'],['SIGABRT','browser_crashed_sigabrt'],['SIGTRAP','browser_crashed_sigtrap'],['SIGBUS','browser_crashed_sigbus'],['SIGSYS','browser_crashed_sigsys'],['SIGILL','browser_crashed_sigill'],['SIGFPE','browser_crashed_sigfpe'],['SIGKILL','browser_killed_sigkill'],['SIGTERM','browser_terminated_sigterm']]);
const VALID_SIGNALS=new Set([...SIGNAL_NAMES.values()]);
const CDP_CLOSE_CAUSES=new Map([
 ['cdp_pipe_oversized_event','browser_cdp_oversized_event'],
 ['cdp_pipe_backpressure','browser_cdp_backpressure'],
 ['cdp_pipe_write_error','browser_cdp_pipe_closed'],
 ['cdp_pipe_read_error','browser_cdp_pipe_closed'],
 ['cdp_pipe_eof','browser_cdp_pipe_closed'],
 ['browser_process_gone','browser_process_gone'],
]);
for(const c of ['browser_exited_oom','browser_exited_disk_full','browser_dbus_disconnected','browser_x11_disconnected','browser_crashed_sigsegv','browser_crashed_sigabrt','browser_crashed_sigtrap','browser_crashed_sigbus','browser_crashed_sigsys','browser_crashed_sigill','browser_crashed_sigfpe','browser_crashed_signal','browser_killed_sigkill','browser_terminated_sigterm','browser_exited_cleanly','browser_exited_error','browser_cdp_oversized_event','browser_cdp_backpressure','browser_cdp_pipe_closed','browser_process_gone'])codes.add(c);

export function decodeExitSignal(code, signal) {
 if(typeof signal==='string'&&VALID_SIGNALS.has(signal))return signal;
 if(Number.isSafeInteger(code)&&code>128&&code<192)return SIGNAL_NAMES.get(code-128)??`SIG${code-128}`;
 return null;
}

// Extract only Chromium's compiled-in source path:line from a FATAL log line, never message text, URLs or secrets.
export function extractChromiumFatalLocation(stderr) {
 const text=typeof stderr==='string'?stderr.slice(-8192):'';
 let last=null;
 for(const match of text.matchAll(/\bFATAL:([a-zA-Z0-9_./-]{1,96}\.(?:cc|h|mm))(?::(\d{1,6})|\((\d{1,6})\))\]/g)){
  const file=match[1], line=match[2]??match[3];
  if(!file.startsWith('/')&&!file.includes('..'))last=`${file}:${line}`;
 }
 return last;
}

export function classifyBrowserExit({code=null, signal=null, stderr='', cdpCloseReason=null}={}) {
 const text=typeof stderr==='string'?stderr.slice(-8192):'';
 const normalizedCode=Number.isSafeInteger(code)?code:null;
 let resolvedSignal=decodeExitSignal(normalizedCode,signal);
 if(!resolvedSignal){
  const sigMatch=/Received signal (\d{1,2})\b/.exec(text);
  if(sigMatch)resolvedSignal=SIGNAL_NAMES.get(Number(sigMatch[1]))??`SIG${sigMatch[1]}`;
 }
 const fatalLocation=extractChromiumFatalLocation(text);
 const cdp=typeof cdpCloseReason==='string'&&CDP_CLOSE_CAUSES.has(cdpCloseReason)?cdpCloseReason:null;
 let cause=null;
 if(/FatalProcessOutOfMemory|Cannot allocate memory|std::bad_alloc|Out of memory/i.test(text))cause='browser_exited_oom';
 else if(/No space left on device/i.test(text))cause='browser_exited_disk_full';
 else if(/D-Bus connection was disconnected|FATAL:dbus\/bus\.cc/i.test(text))cause='browser_dbus_disconnected';
 else if(/X connection error|Fatal IO error|XIO:\s*fatal IO error/i.test(text))cause='browser_x11_disconnected';
 else if(resolvedSignal)cause=SIGNAL_CAUSES.get(resolvedSignal)??'browser_crashed_signal';
 else if(cdp==='cdp_pipe_oversized_event'||cdp==='cdp_pipe_backpressure')cause=CDP_CLOSE_CAUSES.get(cdp);
 else if(normalizedCode===0)cause='browser_exited_cleanly';
 else if(normalizedCode!==null&&normalizedCode>0)cause='browser_exited_error';
 else if(cdp)cause=CDP_CLOSE_CAUSES.get(cdp);
 if(!cause)return null;
 return {cause,code:normalizedCode,signal:resolvedSignal,fatalLocation,cdp};
}

const NON_CRASH_CAUSES=new Set(['browser_exited_cleanly','browser_terminated_sigterm']);
export function isCrashExit(exitInfo) {
 return typeof exitInfo?.cause==='string'&&!NON_CRASH_CAUSES.has(exitInfo.cause);
}

export function browserExitLogLine(exitInfo) {
 if(!exitInfo?.cause)return null;
 const parts=[`browser_exited cause=${exitInfo.cause}`];
 if(exitInfo.signal)parts.push(`signal=${exitInfo.signal}`);
 if(Number.isSafeInteger(exitInfo.code))parts.push(`code=${exitInfo.code}`);
 if(exitInfo.fatalLocation)parts.push(`fatal=${exitInfo.fatalLocation}`);
 if(exitInfo.cdp)parts.push(`cdp=${exitInfo.cdp}`);
 return parts.join(' ').slice(0,160);
}

export function browserExitSummary(exitInfo) {
 if(!exitInfo?.cause)return null;
 const loc=exitInfo.fatalLocation?` at ${exitInfo.fatalLocation}`:'';
 const detail={
  browser_exited_oom:`Chrome ran out of memory${loc}`,
  browser_exited_disk_full:`Chrome hit a full disk${loc}`,
  browser_dbus_disconnected:`Chrome lost its D-Bus connection${loc}`,
  browser_x11_disconnected:`Chrome lost its X11 display connection${loc}`,
  browser_crashed_sigsegv:`Chrome crashed with SIGSEGV${loc}`,
  browser_crashed_sigabrt:`Chrome crashed with SIGABRT${loc}`,
  browser_crashed_sigtrap:`Chrome crashed with SIGTRAP${loc}`,
  browser_crashed_sigbus:`Chrome crashed with SIGBUS${loc}`,
  browser_crashed_sigsys:`Chrome crashed with SIGSYS${loc}`,
  browser_crashed_sigill:`Chrome crashed with SIGILL${loc}`,
  browser_crashed_sigfpe:`Chrome crashed with SIGFPE${loc}`,
  browser_crashed_signal:`Chrome crashed with ${exitInfo.signal??'a signal'}${loc}`,
  browser_killed_sigkill:'Chrome was killed with SIGKILL',
  browser_terminated_sigterm:'Chrome was terminated with SIGTERM',
  browser_exited_cleanly:'Chrome exited with code 0',
  browser_exited_error:`Chrome exited with code ${exitInfo.code??'non-zero'}${loc}`,
  browser_cdp_oversized_event:'CDP pipe closed after an oversized event',
  browser_cdp_backpressure:'CDP pipe closed after write backpressure',
  browser_cdp_pipe_closed:'CDP pipe closed unexpectedly',
  browser_process_gone:'Chrome process exited unexpectedly',
 }[exitInfo.cause];
 return detail?`cause=${exitInfo.cause}: ${detail}`:`cause=${exitInfo.cause}`;
}
