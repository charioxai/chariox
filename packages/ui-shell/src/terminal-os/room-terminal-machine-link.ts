// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RoomBrowserClient } from "@chariox/ui-web-platform/room-browser-host"

/** The link to the machine whose terminals a view shows. A screen that opens before the link is there gets it the moment it is, instead of failing and trying again after a pause. */
export class TerminalMachineLink {
  private client: RoomBrowserClient | null = null
  private waiting: ((client: RoomBrowserClient) => void)[] = []

  get current(): RoomBrowserClient | null { return this.client }

  set current(client: RoomBrowserClient | null) {
    this.client = client
    if (!client) return
    const waiting = this.waiting
    this.waiting = []
    for (const take of waiting) take(client)
  }

  ready(): Promise<RoomBrowserClient> {
    return this.client ? Promise.resolve(this.client) : new Promise(resolve => { this.waiting.push(resolve) })
  }
}
