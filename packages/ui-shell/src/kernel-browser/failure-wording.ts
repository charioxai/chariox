// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a person reads when the Browser view fails: a plain sentence with the next step, never a failure code.
// Every builder takes the public reason code from browserFailureReason(), which stays the diagnostics vocabulary.
const exitCauses: Record<string, string> = {
  browser_exited_oom: "ran out of memory",
  browser_exited_disk_full: "ran out of disk space",
  browser_dbus_disconnected: "lost its desktop bus",
  browser_x11_disconnected: "lost its display",
  browser_crashed_signal: "crashed",
  browser_killed_sigkill: "was killed (SIGKILL)",
  browser_terminated_sigterm: "was terminated (SIGTERM)",
  browser_exited_cleanly: "closed",
  browser_exited_error: "exited with an error",
  browser_cdp_oversized_event: "sent an oversized event",
  browser_cdp_backpressure: "pipe backed up",
  browser_cdp_pipe_closed: "connection closed",
  browser_process_gone: "exited",
}
export function browserExitPhrase(reason: string): string | null {
  const e = exitCauses[reason]
  if (e) return "the browser " + e
  const c = /^browser_crashed_(sig[a-z]+)$/.exec(reason)
  return c ? `the browser crashed (${c[1]!.toUpperCase()})` : null
}
const causes: ReadonlyMap<string, string> = new Map([
  ["local_transport_error", "the connection to the machine was interrupted"],
  ["target_not_connected", "the machine is not connected"],
  ["target_disconnected", "the machine is not connected"],
  ["protected_video_disabled", "video is turned off on this machine"],
  ["input_epoch_stale", "the page changed while you were typing"],
  ["cloud_network_unavailable", "Chariox Cloud could not be reached"],
  ["cloud_sign_in_required", "your Cloud sign-in expired"],
  ["cloud_access_denied", "this Cloud account may not use this machine"],
  ["cloud_request_failed", "a request to Chariox Cloud failed"],
  ["browser_unavailable", "the browser is not running on this machine"],
  // Row 548 / 954: the kernel is bringing a lost browser back; name the real exit cause when known.
  ["browser_restarting", "the browser is restarting"],
  ["browser_action_cancelled", "the browser action was cancelled"],
  ["kernel request timed out", "the browser took too long to answer"],
  ["browser_cdp_timeout", "the browser took too long to answer"],
  ["user_domain_foreign_owner", "another agent controls this browser"],
  ["user_domain_stale_epoch", "the page changed before the action reached it"],
  ["user_domain_stale_reference", "the page changed before the action reached it"],
  ["user_domain_not_granted", "this browser has not been shared with the agent"],
  ["user_domain_sensitive_requires_focus", "this page needs the focused agent to act on it"],
  ["browser_root_user_unsupported", "the machine's browser cannot run as the root user, so the machine must run as a normal user"],
  ["browser_launch_failed", "the browser could not start on this machine"],
  ["browser_executable_missing", "no browser is installed on this machine"],
  ["browser_runtime_node_missing", "the browser runtime (Node.js) is missing on this machine. Run Chariox Setup's repair on this machine or install Node.js"],
  ["browser_controller_missing", "the browser component is not installed on this machine. Run Chariox Setup's repair on this machine"],
  ["desktop_prerequisite_xvfb_unavailable", "the display program Xvfb is missing on this machine. Run Chariox Setup's repair on this machine"],
  ["desktop_prerequisite_bwrap_unavailable", "the sandbox program bwrap (Bubblewrap) is missing on this machine. Run Chariox Setup's repair on this machine"],
  ["desktop_prerequisite_dbus_daemon_unavailable", "the desktop bus program dbus-daemon is missing on this machine. Run Chariox Setup's repair on this machine"],
  ["desktop_prerequisite_openbox_unavailable", "the window manager openbox is missing on this machine. Run Chariox Setup's repair on this machine"],
  ["desktop_prerequisite_setxkbmap_unavailable", "the keyboard layout program setxkbmap is missing on this machine. Run Chariox Setup's repair on this machine"],
  ["desktop_executable_unavailable", "a desktop program the browser needs is missing on this machine. Run Chariox Setup's repair on this machine"],
  ["native_keyboard_pillow_missing", "the Python Pillow library is missing on this machine. Run Chariox Setup's repair on this machine"],
  ["native_keyboard_xlib_missing", "the Python Xlib library is missing on this machine. Run Chariox Setup's repair on this machine"],
  ["browser_pivot_root_missing", "the program pivot_root is missing on this machine. Install the package that has it: util-linux, on Ubuntu 26.04 util-linux-extra"],
  ["browser_executable_unavailable", "no browser was found on this machine. Install Chromium or Chrome"],
  ["browser_account_unavailable", "this machine has no usable account for its browser. Check that the programs useradd and getent are installed and that chariox-browser is a locked system account"],
  ["browser_confinement_nested", "Chariox already runs inside Bubblewrap on this machine, so the browser cannot get a closed area of its own. Start Chariox as a service of the machine"],
  ["browser_mount_not_permitted", "the Chariox service on this machine lacks the right CAP_SYS_ADMIN. Check the service's configuration"],
  ["browser_ownership_not_permitted", "the Chariox service on this machine lacks the right CAP_CHOWN. Check the service's configuration"],
  ["browser_confinement_denied", "Linux does not permit the browser's closed area on this machine. Check AppArmor, the rule for user namespaces and the rights of the Chariox service"],
  ["browser_user_namespace_denied", "Linux does not permit its closed area on this machine. Run the Chariox Setup there again"],
  ["browser_user_namespaces_disabled", "Linux permits no user namespaces on this machine (user.max_user_namespaces=0). Raise user.max_user_namespaces above 0"],
  ["browser_policy_mount_denied", "Linux does not permit the folder with its rules on this machine. Run the Chariox Setup there again"],
  ["browser_confinement_check_failed", "the check of the browser's closed area failed on this machine. Check the configuration of the Chariox service and that Bubblewrap and util-linux are installed"],
  ["browser_launcher_missing", "the program unshare is missing on this machine. Install the package that has it: util-linux"],
  ["browser_executable_permission_denied", "this machine may not run its browser"],
  ["browser_sandbox_unavailable", "the browser's sandbox is not available on this machine"],
  ["browser_namespace_permission_denied", "the browser's sandbox is not permitted on this machine"],
  ["browser_display_unavailable", "this machine has no display for the browser"],
  ["browser_cdp_disconnected", "the browser closed the connection"],
  ["browser_cdp_socket_error", "the browser closed the connection"],
  ["browser_connection_changed", "the browser restarted"],
  ["browser_navigation_invalid", "that address cannot be opened (use http, https, or about:blank)"],
  ["browser_navigation_failed", "the page could not be loaded"],
  ["browser_tab_close_failed", "the tab could not be closed"],
  ["browser_target_not_found", "that tab is no longer open"],
  ["stale_document_reference", "the page changed before the action reached it"],
  ["browser_tab_limit", "too many tabs are open"],
  ["browser_profile_in_use", "another browser is using this profile"],
  ["browser_subscription_limit", "too many views are open on this browser"],
  ["browser_action_timeout", "the browser took too long to answer"],
  ["browser_wait_timeout", "the browser took too long to answer"],
  ["browser_macos_keychain_waiting", "a keychain question is waiting for an answer on the machine's screen"],
  ["display_starting", "the tab strip is still starting"],
  ["band_first_frame_timeout", "the page took too long to paint"],
  ["browser_view_retired", "the page view was closed"],
  ["resize_acknowledgement_mismatch", "the browser window size changed"],
  ["byte_budget", "the page is too large to mirror"],
  ["node_budget", "the page is too large to mirror"],
  ["observer_unavailable", "this page cannot be mirrored"],
  ["browser_resize_viewport_bounds", "this browser area is outside the supported size range"],
  ["browser_resize_even_dimensions", "this browser area could not be aligned to an even pixel size"],
  ["browser_resize_target_retired", "the page view changed while resizing"],
  ["browser_resize_window_not_normal", "the browser window is minimized or maximized"],
  ["browser_resize_geometry_unavailable", "the browser window geometry was unavailable"],
  ["browser_resize_window_lease_retired", "the browser window changed while resizing"],
])

// Row 2089 / Row 2480: reasons that stay until someone changes the machine.
const cannotStartReasons: ReadonlySet<string> = new Set([
  "browser_pivot_root_missing",
  "browser_account_unavailable",
  "browser_confinement_nested",
  "browser_mount_not_permitted",
  "browser_ownership_not_permitted",
  "browser_confinement_denied",
  "browser_user_namespace_denied",
  "browser_user_namespaces_disabled",
  "browser_policy_mount_denied",
  "browser_confinement_check_failed",
  "browser_launcher_missing",
  "browser_executable_unavailable",
  "browser_executable_missing",
  "browser_executable_permission_denied",
  "browser_runtime_node_missing",
  "browser_controller_missing",
  "browser_sandbox_unavailable",
  "browser_namespace_permission_denied",
  "browser_root_user_unsupported",
  "desktop_prerequisite_bwrap_unavailable",
  "desktop_prerequisite_xvfb_unavailable",
  "desktop_prerequisite_dbus_daemon_unavailable",
  "desktop_prerequisite_openbox_unavailable",
  "desktop_prerequisite_setxkbmap_unavailable",
  "desktop_executable_unavailable",
  "native_keyboard_pillow_missing",
  "native_keyboard_xlib_missing",
])
const hostTokenPattern = /\b((?:browser|desktop_prerequisite|desktop_executable|native_keyboard)_[a-z0-9_]+)\b/g
function hostTokens(reason: string): string[] {
  const tokens: string[] = []
  if (causes.has(reason)) tokens.push(reason)
  for (const match of reason.matchAll(hostTokenPattern)) {
    const token = match[1]!
    if (!tokens.includes(token)) tokens.push(token)
  }
  return tokens
}

function knownCause(reason: string): string | null {
  const known = causes.get(reason) ?? browserExitPhrase(reason)
  if (known) return known
  const http = /^cloud_request_http_(\d{3})$/.exec(reason)
  if (http) return `Chariox Cloud answered with an error (${http[1]})`
  if (reason.startsWith("MD-DISPLAY: push pump ")) return "the browser video stopped"
  if (reason === "MD-DISPLAY: invalid geometry/binding") return "the browser display size changed"
  // The mirrors and regions no longer add the tracker prefix to their fixed closed messages; older builds did.
  if (/^MP-\d+: (?:mirror closed|closed attachment|region surface retired|region closed)/.test(reason) || /^(?:mirror closed(?: during (?:navigation|validation|transfer))?|region surface retired|region closed before its input was sent)$/.test(reason)) return "the page view was closed"
  // The mirror v2 validator no longer adds the tracker prefix to these; older builds did.
  if (/^MP-\d+: (?:stale or foreign mirror|foreign mirror packet|mirror lost base)/.test(reason) || /^(?:stale or foreign mirror|foreign mirror packet|mirror lost base)$/.test(reason)) return "the page changed under the view"
  if (/^MP-\d+: /.test(reason)) return "the page could not be shown safely"
  if (/^Browser (?:display|input|mirror) /.test(reason)) return "the browser display was closed"
  // A host failure reaches the viewer as "Error <token> <file>:<line>:<column>". Prefer a specific lasting start refusal over a generic wrapper code.
  const tokens = hostTokens(reason)
  const lasting = tokens.find(token => cannotStartReasons.has(token))
  if (lasting) return causes.get(lasting) ?? null
  for (const token of tokens) {
    const phrase = causes.get(token) ?? browserExitPhrase(token)
    if (phrase) return phrase
  }
  return null
}

// Row 2647: on macOS, a waiting SecurityAgent keychain question blocks Chrome's replies until answered on the Mac's own screen.
const macosKeychainWaitingSuffix = "is showing a keychain question on its own screen. Answer it there and this page opens by itself."
export const macosKeychainWaitingNotice = (machineName?: string | null): string => {
  const clean = typeof machineName === "string" ? machineName.trim() : ""
  return `${clean || "That Mac"} ${macosKeychainWaitingSuffix}`
}
export const browserMacosKeychainNotice = (reason: string, machineName?: string | null): string | null =>
  hostTokens(reason).includes("browser_macos_keychain_waiting") ? macosKeychainWaitingNotice(machineName) : null
export const isMacosKeychainNotice = (message: string | null | undefined): boolean =>
  typeof message === "string" && message.endsWith(macosKeychainWaitingSuffix)

// Reasons that stay until someone changes the machine: the first open says them at once instead of waiting for a browser that cannot come.
export const browserCannotStart = (reason: string): string | null => {
  const lasting = hostTokens(reason).find(token => cannotStartReasons.has(token))
  const why = lasting ? causes.get(lasting) : null
  return why ? `The browser cannot start because ${why}.` : null
}

const cause = (reason: string): string => knownCause(reason) ?? "of an unexpected problem"

export const browserViewInterrupted = (reason: string, videoReason?: string): string =>
  videoReason === undefined
    ? `The browser view stopped because ${cause(reason)}. Reconnecting…`
    : `The browser view stopped because ${cause(reason)}, and video is unavailable because ${cause(videoReason)}. Reconnecting…`

export const browserVideoInterrupted = (reason: string): string =>
  `The browser video stopped because ${cause(reason)}. Reconnecting…`

export const browserInputRefused = (reason: string): string =>
  `Your input was not delivered because ${cause(reason)}. Try again.`

export const browserInputInterrupted = (reason: string): string =>
  `Your input was not delivered because ${cause(reason)}. Close and reopen Browser to retry.`

export const browserInputWaiting = (reason: string): string =>
  `Your input is waiting because ${cause(reason)}. The tab strip is reconnecting…`

export const browserRestartingNotice = (reason: string | null): string => {
  const host = reason ? /\b(browser_[a-z0-9_]+)\b/.exec(reason)?.[1] : null
  const known = reason ? (browserExitPhrase(reason) ?? (host ? browserExitPhrase(host) : null)) : null
  return known ? `${known[0]!.toUpperCase()}${known.slice(1)} and is restarting…` : "The browser is restarting…"
}

export const browserTabStripInterrupted = (reason: string): string =>
  `The tab strip stopped because ${cause(reason)}. Reconnecting…`

const resizeConnectionReasons = new Set([
  "local_transport_error", "target_not_connected",
  "cloud_network_unavailable", "cloud_sign_in_required", "cloud_access_denied", "cloud_request_failed",
])
// Rows 1218, 1217: when a resize fails, report the true reason instead of blaming a healthy connection.
export const browserResizeFailure = (reason: string): string => {
  const why = cause(reason)
  if (resizeConnectionReasons.has(reason) || /^cloud_request_http_\d{3}$/.test(reason)) {
    return `The browser couldn't follow this resize because ${why}. Resize again after the connection recovers.`
  }
  if (reason === "browser_resize_viewport_bounds") {
    return `The browser couldn't follow this resize because ${why}. Resize the browser pane to at least 320×200.`
  }
  if (reason === "browser_resize_window_not_normal") {
    return `The browser couldn't follow this resize because ${why}. Restore the browser window and resize again.`
  }
  if (reason === "browser_restarting" || browserExitPhrase(reason) !== null) {
    return `The browser couldn't follow this resize because ${why}. Resize again once the browser finishes restarting.`
  }
  if (reason === "browser_unavailable") {
    return `The browser couldn't follow this resize because ${why}. Reopen Browser and resize again.`
  }
  return `The browser couldn't follow this resize because ${why}. Refresh the browser view and resize again.`
}

// A failed browser action (open, navigate, reconnect) names the cause when it is known. A sentence the viewer wrote itself passes
// through; anything else, which can carry transport text, is replaced by the fallback.
export function browserActionFailure(error: unknown, reason: string, fallback: string): string {
  const known = knownCause(reason)
  if (known) return `The browser action failed because ${known}. Try again, or close and reopen Browser.`
  const message = error instanceof Error ? error.message : ""
  return /^[A-Z][A-Za-z0-9 ,;'’.-]{3,120}[.…]$/.test(message) ? message : fallback
}
