// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/**
 * Matches the parts of the page a person cannot use: `inert` ones, and on a phone the locked shell, a pane out of view and what lies
 * under a sheet. Those three carry a mark of their own instead, because every element inherits `inert` and would be restyled when it comes or goes.
 */
export const outOfReach = "[inert], [data-shell-locked], [data-out-of-view], [data-under-sheet]"
