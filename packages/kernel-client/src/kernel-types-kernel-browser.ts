// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { KernelBrowserMirrorAction } from "./browser-mirror-types.js"
// MD-2: protocol 417; user identity comes from transport admission, never this payload.
export type KernelBrowserInput =
  // Protocol 530: middle/right buttons and the drag reach only the browser_chrome band.
  | { kind: "click"; x: number; y: number; button?: "middle" | "right" }
  | { kind: "drag"; x: number; y: number; to_x: number; to_y: number }
  // Protocol 1093: a person's primary button on the live video, at the finger's own times. `press` names one press; `hold` says it still rests.
  | { kind: "press"; phase: "down" | "move" | "hold" | "up" | "cancel"; press: number; x: number; y: number }
  // Protocol 1093: a person's key on the live video goes down, repeats and goes up as their own does. `press` names one key from down to up; `hold` says it still rests.
  | { kind: "keystroke"; phase: "down"; press: number; key: string; code: string; key_code: number; modifiers: number; repeat?: true }
  | { kind: "keystroke"; phase: "hold" | "cancel"; press: number }
  | { kind: "keystroke"; phase: "up"; press: number; modifiers: number }
  | { kind: "text"; text: string }
  | { kind: "key"; key: string; modifiers?: number }
  | { kind: "scroll"; x: number; y: number; delta_x: number; delta_y: number }
// MP-08/MP-10/MP-11: 519 references, never client crop geometry.
export type KernelBrowserDisplayTarget =
  | { kind: "region"; mirror_subscription_id: string; document_id: string; sequence: number; region_id: string }
  | { kind: "browser_chrome"; window_generation: number }
  // Protocol 530: a popup of the band's window, by its id in the state's chrome_window.auxiliary.
  | { kind: "browser_auxiliary"; window_generation: number; auxiliary_id: number }
  | { kind: "browser_window"; window_generation: number }
export type KernelBrowserOpenMirror = {
  device_scale_factor: 1 | 2
  wire?: 2
  navigation_preview?: true
  viewport_first?: true
  visited_links?: true
  layout_delta?: true
  font_requirements?: true
  font_absent?: true
  inline_initial_packet?: true
  known_sheets?: string[]
  known_fonts?: string[]
  layout_width?: number
  layout_height?: number
}
export type KernelBrowserPlainCommand =
  | { op: "paste_secret"; credential_id: string; tab_id: string; generation: number }

  | { op: "grant_leased_computer"; agent_id: string; target: KernelDesktopTarget }
  | { op: "revoke_leased_computer"; agent_id: string }
  | { op: "computer"; command: KernelComputerCommand }
  // Protocol 556: `state` that waits (<= 2000 ms) until it differs from the `revision` the caller holds ("" reads at once).
  | { op: "state_wait"; after: string; wait_ms: number; known_favicons?: string[]; owner_scope?: "person" }
  | { op: "mirror_subscribe"; tab_id: string; generation: number; device_scale_factor: 1 | 2; wire?: 2; navigation_preview?: true; viewport_first?: true; visited_links?: true; layout_delta?: true; font_requirements?: true; font_absent?: true; layout_width?: number; layout_height?: number }
  | { op: "mirror_next"; subscription_id: string; generation: number; after_sequence: number; drift_nodes: string[]; known_sheets?: string[]; known_fonts?: string[]; wait_ms?: number; resend?: true; flush?: true }
  | { op: "mirror_close"; subscription_id: string; generation: number }
  | { op: "mirror_input"; tab_id: string; generation: number; document_id: string; subscription_id: string; sequence: number; action: KernelBrowserMirrorAction }
  | { op: "display_capture" | "display_takeover" | "display_release"; tab_id: string; generation: number }
  | { op: "display_actors" }
  | { op: "display_subscribe"; target?: KernelBrowserDisplayTarget; tab_id: string; generation: number; codecs: string[]; bitrate: number; device_scale_factor: 1 | 2; initial_push?: boolean; resize_rebind?: boolean; tab_display?: boolean; viewer_density_stills?: boolean; focused?: boolean }
  | { op: "display_next"; subscription_id: string; generation: number; after_sequence: number }
  // MP-08/MP-10/MP-11: fresh admission and delivery identity, same producer.
  | { op: "display_suspend" | "display_resume"; subscription_id: string; generation: number }
  // MP-08/MP-10 (protocol 720): park a Tab display while the DOM mirror paints; the Tab's next commit unparks it.
  | { op: "display_park"; subscription_id: string; generation: number; parked: boolean }
  // Row 871 (protocol 1040): update whether a watched Browser display's view is focused for CPU-bound fallback.
  | { op: "display_focus"; subscription_id: string; generation: number; focused: boolean }
  // MP-08/MP-10: protocol 491 push acknowledgement on a relay display subscription.
  | { op: "display_ack"; subscription_id: string; generation: number; sequence: number; lost: boolean; held_ms?: number; paused?: boolean }
  | { op: "display_input"; binding_id?: string; sequence?: number; tab_id: string; generation: number; document_id: string; input: KernelBrowserInput }
  // Row 548 (protocol 1015): `restart` stops the controller and starts a fresh one; the answer is the restored browser state.
  // Row 745 (protocol 1027): `signed_in_sites` lists cookie sites without launching Chrome; `sign_out_site` clears one site.
  | { op: "start" | "state" | "stop" | "restart" | "signed_in_sites" }
  | { op: "sign_out_site"; site: string }
  | { op: "open"; url: string; mirror_subscribe?: KernelBrowserOpenMirror }
  | { op: "close" | "snapshot" | "screenshot"; tab_id: string; generation: number }
  | { op: "resize"; tab_id: string; generation: number; width: number; height: number }
  | { op: "navigate"; tab_id: string; generation: number; url: string }
  // Protocol 986: a person asks Chrome itself to show a Tab (never an agent).
  | { op: "show_tab"; tab_id: string; generation: number }
  // Row 502 (protocol 1026): mute or unmute a Tab (both people and agents).
  | { op: "mute"; tab_id: string; generation: number; muted: boolean }
  | { op: "input"; tab_id: string; generation: number; input: KernelBrowserInput }
  | { op: "cancel_download"; tab_id: string; generation: number; download_id: string }
  | { op: "dialog"; tab_id: string; generation: number; document_id: string; dialog_id: string; action: "accept" | "dismiss"; prompt_text?: string }
  | { op: "unsubscribe"; subscription_id: string; generation: number }
// Row 871 (protocol 1040): Room-scoped Browser commands bind Tab ownership, filtered state, downloads, and watched views to that Room.
export type KernelBrowserRoomCommand = Extract<
  KernelBrowserPlainCommand,
  {
    op:
      | "open"
      | "navigate"
      | "input"
      | "mirror_input"
      | "display_input"
      | "state"
      | "state_wait"
      | "show_tab"
      | "close"
      | "display_subscribe"
      | "display_focus"
      | "display_park"
      | "display_suspend"
      | "display_resume"
      | "unsubscribe"
      | "mirror_subscribe"
  }
>
export type KernelBrowserCommand =
  | KernelBrowserPlainCommand
  | { op: "room"; session_id: string; command: KernelBrowserRoomCommand }
  // Finished downloads of the Room; `after` is the `revision` the caller holds ("" reads at once).
  | { op: "downloads_wait"; session_id: string; after?: string; wait_ms: number }
  // Show a finished download in the file manager of the kernel's own computer (`native: false` elsewhere).
  | { op: "reveal_download"; session_id: string; download_id: string }
export type KernelBrowserRequest = { KernelBrowser: { command: KernelBrowserCommand } }
export type KernelBrowserFrame = {
  generation: number; tab_id: string; mime_type: "image/png" | "image/jpeg";
  data_base64: string; width: number; height: number; sequence?: number
}
// Local 1015: the answer to a leased desktop grant or revoke.
export type KernelLeasedComputerResult = { agent_id: string; leased_computer: boolean }
export type KernelBrowserTabActor = { actor_id: string; kind: "agent" | "human"; display_label: string }
export type KernelBrowserAgentActivity = { sequence: number; tab_id: string; actor: KernelBrowserTabActor }
export type KernelBrowserTab = { can_go_back?: boolean | null; can_go_forward?: boolean | null; back_url?: string | null; forward_url?: string | null; favicon_hash?: string | null; favicon_png_base64?: string; tab_id: string; document_id: string; url: string; title: string; muted?: boolean; opened_by?: KernelBrowserTabActor | null; owner_room_id?: string | null; opener_tab_id?: string; taken_over?: boolean }
export type KernelBrowserDialog = {
  dialog_id: string; tab_id: string; generation: number; document_id: string;
  kind: "alert" | "confirm" | "prompt" | "beforeunload" | "permission" | "save_password"; message: string; origin: string; default_prompt?: string
}
export type KernelBrowserDownload = {
  download_id: string; tab_id: string; name: string;
  state: "in_progress" | "done" | "failed" | "cancelled"; bytes: number;
  path: string | null; reason?: string
}
export type KernelBrowserRoomDownloads = {
  downloads: { download_id: string; name: string; path: string }[]
  revision: string
}
export type KernelBrowserRevealResult = { native: boolean }
export type KernelBrowserSignedInSite = { site: string; cookie_count: number }
export type KernelBrowserResult = {
  downloads?: KernelBrowserDownload[];
  active_tab_id?: string | null;
  generation?: number; state?: "ready" | "stopped"; tabs?: KernelBrowserTab[]; agent_activity?: KernelBrowserAgentActivity | null;
  sites?: KernelBrowserSignedInSite[]; site?: string; cleared_cookies?: number;
  tab_id?: string; subscription_id?: string; mirror_subscription?: Record<string, unknown>; frame?: KernelBrowserFrame | null;
  snapshot?: unknown; unsubscribed?: boolean;
  // Protocol 556: a `state_wait` reply's opaque revision, echoed back as the next `after`.
  revision?: string
  // Protocol 1008: a `state_wait` that ended without a change answers only `revision` and
  // `unchanged: true`; the caller keeps the state it read last.
  unchanged?: true
  // Protocol 630/233: absent on older kernels.
  dialogs?: KernelBrowserDialog[]
} | KernelBrowserRoomDownloads | KernelBrowserRevealResult | KernelBrowserFrame | KernelLeasedComputerResult

// MP-08 / MP-11: local446; same typed surface for MCP and terminal transports.
export type KernelDesktopTarget = { surface_id: string; generation: string }
export type KernelComputerInput =
  | { kind: "text" | "composition"; text: string }
  | { kind: "keycode"; keycode: number; state: "down" | "up" }
  | { kind: "key"; key: string }
  | { kind: "hold"; key: string; duration_ms: number }
  | { kind: "pointer_hold"; x: number; y: number; button: number; duration_ms: number }
  | { kind: "click"; x: number; y: number; button: number }
  | { kind: "move"; x: number; y: number }
  | { kind: "drag"; x: number; y: number; to_x: number; to_y: number; button: number }
  | { kind: "scroll"; x: number; y: number; steps: number }
  | { kind: "clipboard_write"; text: string }
export type KernelComputerCommand =
  | { op: "installed_applications"; target: KernelDesktopTarget }
  | { op: "launch_application"; target: KernelDesktopTarget; application_id: string }
  | { op: "display_subscribe"; target: KernelDesktopTarget; codecs: string[]; bitrate: number; device_scale_factor: 1 | 2 }
  | { op: "start" | "state" | "actors" }
  | { op: "snapshot" | "screenshot" | "clipboard_read" | "takeover" | "release"; target: KernelDesktopTarget }
  | { op: "ocr"; target: KernelDesktopTarget; query: string | null }
  | { op: "input"; target: KernelDesktopTarget; input: KernelComputerInput }
  | { op: "target_action"; target: KernelDesktopTarget; tree_revision: number; target_id: string; action: string }
