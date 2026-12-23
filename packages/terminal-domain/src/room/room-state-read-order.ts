// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Room snapshots and Hide acknowledgements share an order across Room views and reconnects.
let order = 0
export const nextRoomStateReadOrder = (): number => ++order
export const currentRoomStateReadOrder = (): number => order
