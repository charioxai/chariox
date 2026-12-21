// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { decodeWindowResources } from "@chariox/terminal-domain"

/**
 * A lazily loaded surface that reads a window resource (docs/CLIENT_DATA_PLANE.md 4.6) draws once its code and the window resources'
 * decoders are both in, so its first read already has what was remembered or fed for them. The two load side by side.
 */
export async function withWindowDecoders<M>(chunk: Promise<M>): Promise<M> {
  const [module] = await Promise.all([chunk, decodeWindowResources()])
  return module
}
