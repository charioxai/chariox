// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** A card's browser authority, supplied by the home kernel; never selected by the viewer. */
export interface RoomBrowserBinding {
  readonly session_id: string
  readonly environment_id: string
}

/** The kernel resolves and follows this region in the Tab's CSS viewport. */
export interface RoomBrowserRegion {
  readonly tab_id: string
  readonly ref: string
  readonly generation: number
  readonly document_id: string
  readonly origin: string
  readonly rect: { readonly x: number; readonly y: number; readonly width: number; readonly height: number }
  readonly viewport_width: number
  readonly viewport_height: number
}

export type RoomSharedDisplayBinding = {
  generation:number; subscription_id:string; codec:string; bitrate:number; device_scale_factor:1|2
  source:{kind:"desktop";surface_id:string;generation:string;width:number;height:number}; resumed?:boolean
}
