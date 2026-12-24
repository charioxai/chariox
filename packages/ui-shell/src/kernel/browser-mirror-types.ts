// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// local protocol 443; kernel remains browser authority.
import type { KernelBrowserInput } from './kernel-types-kernel-browser.js'
export type KernelBrowserMirrorAction =
  | { kind: 'click' | 'focus'; node_id: string }
  | { kind: 'text'; node_id: string; text: string }
  | { kind: 'scroll'; node_id: string; delta_x: number; delta_y: number }
  | { kind: 'key'; key: string }
  | { kind: 'selection'; anchor_id: string; anchor_offset: number; focus_id: string; focus_offset: number }
  | { kind: 'composition'; node_id: string; text: string; selection_start: number; selection_end: number }
  | { kind: 'coordinate'; input: KernelBrowserInput }
