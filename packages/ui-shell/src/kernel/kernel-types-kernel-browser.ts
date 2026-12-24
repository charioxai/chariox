// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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
// 519 references, never client crop geometry.
export type KernelBrowserDisplayTarget =
  | { kind: "region"; mirror_subscription_id: string; document_id: string; sequence: number; region_id: string }
  | { kind: "browser_chrome"; window_generation: number }
  // Protocol 530: a popup of the band's window, by its id in the state's chrome_window.auxiliary.
  | { kind: "browser_auxiliary"; window_generation: number; auxiliary_id: number }
  | { kind: "browser_window"; window_generation: number }
export type KernelBrowserOpenMirror = {
  device_scale_factor: 1 | 2; wire?: 2; navigation_preview?: true; font_requirements?: true; font_absent?: true
  viewport_first?: true; visited_links?: true; layout_delta?: true; layout_width?: number; layout_height?: number
  inline_initial_packet?: true; known_sheets?: string[]; known_fonts?: string[]
}
export type KernelBrowserCommand =
  | { op: "mirror_subscribe"; tab_id: string; generation: number; device_scale_factor: 1 | 2; wire?: 2; navigation_preview?: true; font_requirements?: true; font_absent?: true; viewport_first?: true; visited_links?: true; layout_delta?: true; layout_width?: number; layout_height?: number; inline_initial_packet?: true; known_sheets?: string[]; known_fonts?: string[] }
  | { op: "mirror_next"; subscription_id: string; generation: number; after_sequence: number; drift_nodes: string[]; known_sheets?: string[]; known_fonts?: string[]; wait_ms?: number; resend?: true; flush?: true }
  | { op: "mirror_close"; subscription_id: string; generation: number }
  | { op: "mirror_input"; tab_id: string; generation: number; document_id: string; subscription_id: string; sequence: number; action: KernelBrowserMirrorAction }
  | { op: "display_capture" | "display_takeover" | "display_release"; tab_id: string; generation: number }
  | { op: "display_actors" }
  | { op: "display_subscribe"; target?: KernelBrowserDisplayTarget; tab_id: string; generation: number; codecs: string[]; bitrate: number; device_scale_factor: 1 | 2; initial_push?: boolean }
  | { op: "display_next"; subscription_id: string; generation: number; after_sequence: number }
  // protocol 491 push acknowledgement on a relay display subscription.
  | { op: "display_ack"; subscription_id: string; generation: number; sequence: number; lost: boolean; held_ms?: number; paused?: boolean }
  | { op: "display_input"; binding_id?: string; sequence?: number; tab_id: string; generation: number; document_id: string; input: KernelBrowserInput }
  | { op: "start" | "state" | "stop" | "signed_in_sites" }
  | { op: "sign_out_site"; site: string }
  | { op: "open"; url: string; mirror_subscribe?: KernelBrowserOpenMirror }
  | { op: "close" | "snapshot" | "screenshot"; tab_id: string; generation: number }
  | { op: "navigate"; tab_id: string; generation: number; url: string }
  | { op: "mute"; tab_id: string; generation: number; muted: boolean }
  | { op: "input"; tab_id: string; generation: number; input: KernelBrowserInput }
  | { op: "unsubscribe"; subscription_id: string; generation: number }
export type KernelBrowserRequest = { KernelBrowser: { command: KernelBrowserCommand } }
export type KernelBrowserFrame = {
  generation: number; tab_id: string; mime_type: "image/png" | "image/jpeg";
  data_base64: string; width: number; height: number; sequence?: number
}
export type KernelBrowserTabActor = { actor_id: string; kind: "agent" | "human"; display_label: string }
export type KernelBrowserAgentActivity = { sequence: number; tab_id: string; actor: KernelBrowserTabActor }
export type KernelBrowserTab = { tab_id: string; document_id: string; url: string; title: string; opened_by?: KernelBrowserTabActor | null; back_url?: string | null; forward_url?: string | null; muted?: boolean }
export type KernelBrowserSignedInSite = { site: string; cookie_count: number }
export type KernelBrowserResult = {
  generation?: number; state?: "ready" | "stopped"; tabs?: KernelBrowserTab[]; agent_activity?: KernelBrowserAgentActivity | null;
  sites?: KernelBrowserSignedInSite[]; site?: string; cleared_cookies?: number;
  tab_id?: string; subscription_id?: string; frame?: KernelBrowserFrame | null;
  snapshot?: unknown; unsubscribed?: boolean;
} | KernelBrowserFrame
