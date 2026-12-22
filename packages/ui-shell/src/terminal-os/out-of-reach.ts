// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/**
 * Matches the parts of the page a person cannot use: `inert` ones, and on a phone the locked shell and a pane out of view. Those two are
 * hidden with content-visibility instead, because every element inherits `inert` and would be restyled when it comes or goes.
 */
export const outOfReach = "[inert], [data-shell-locked], [data-out-of-view]"
