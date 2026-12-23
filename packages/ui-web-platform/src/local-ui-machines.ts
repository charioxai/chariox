// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The account's other machines on a kernel's own page. The page has no Cloud session: its own kernel lists the machines and
// issues each connection, bound to this page's key, as it does for a terminal. An unlinked kernel lists none.
import { listMachinesRequest, readMachines, type KernelDirectory, type KernelEntry, type KernelId, type KernelLink, type KernelRequest, type RelayAccess, type RelayGrant } from "@chariox/terminal-domain"

interface KernelClientConnection {
  readonly relay_url: string
  readonly relay_token: string
  readonly target_daemon_id?: string
  readonly token_expires_at?: string
}

function readConnection(answer: unknown): KernelClientConnection {
  const connection = (answer as { KernelClientConnectionResolved?: { connection?: Partial<KernelClientConnection> } } | null)?.KernelClientConnectionResolved?.connection
  if (typeof connection?.relay_url !== "string" || typeof connection.relay_token !== "string" || typeof connection.token_expires_at !== "string") {
    throw new Error("This device could not get a connection to that machine.")
  }
  return connection as KernelClientConnection
}

/**
 * Right after a sign-in or a restart the kernel knows no other machine until its own connection to the relay is up. It announces a
 * change only every 15 seconds, so the page asks again after these pauses while it knows no other machine.
 */
const askAgainAfterMs = [1000, 2000, 3000, 4000, 5000]

/** `cloud`: the kernel names a Cloud. Beside a private relay it names none, and the page may not open that relay, so it lists no other machine. */
export function localUiMachines(ownKernelId: KernelId, cloud: boolean, wait: (ms: number) => Promise<void> = ms => new Promise(resolve => { setTimeout(resolve, ms) })) {
  let ownLink: KernelLink | null = null
  let ownName = "This device"
  let others: readonly KernelEntry[] = []
  let read = 0
  const listeners = new Set<() => void>()
  const changed = () => { for (const listener of [...listeners]) listener() }

  const apply = (value: unknown) => {
    const payload = readMachines(value)
    if (!payload) return
    const listed = payload.machines.flatMap(machine => {
      const name = (machine as { display_name?: unknown }).display_name
      return (machine.kernels ?? []).map((kernel): KernelEntry => ({
        kernelId: kernel.kernel_id as KernelId,
        displayName: typeof name === "string" && name ? name : machine.machine_id,
        machineId: machine.machine_id,
        machineName: typeof name === "string" && name ? name : null,
        issuer: "cloud",
        presence: machine.presence === "online" ? "online" : "offline",
      }))
    }).filter(entry => entry.kernelId !== ownKernelId)
    const live = new Set(listed.map(entry => entry.kernelId))
    // A machine that dropped names no kernels any more: those this page already knows stay listed, offline, until the account drops it.
    const offlineNames = new Map<string, string>()
    for (const machine of payload.offline_machines) {
      const label = machine.display_name.trim()
      if (label) offlineNames.set(machine.machine_id, label)
    }
    const known = new Set([...payload.machines, ...payload.offline_machines].map(machine => machine.machine_id))
    const inventoried = new Set(listed.map(entry => entry.machineId))
    const dropped = others.filter(entry => !live.has(entry.kernelId) && known.has(entry.machineId ?? "") && !inventoried.has(entry.machineId))
      .map((entry): KernelEntry => {
        const offlineName = entry.machineId ? offlineNames.get(entry.machineId) : undefined
        return {
          ...entry,
          ...(offlineName ? { displayName: offlineName, machineName: offlineName } : {}),
          presence: "offline",
        }
      })
    const next = [...listed, ...dropped]
    if (JSON.stringify(next) === JSON.stringify(others)) return
    others = next
    changed()
  }

  const directory: KernelDirectory = {
    list: async () => [{ kernelId: ownKernelId, displayName: ownName, issuer: "kernel", presence: "online" }, ...others],
    onChanged(listener) { listeners.add(listener); return () => { listeners.delete(listener) } },
  }

  const relayAccess: RelayAccess<RelayGrant> = {
    issuer: "cloud",
    async grant({ targetDaemonId, publicKeyThumbprint }) {
      if (!targetDaemonId || !publicKeyThumbprint) throw new Error("A connection needs a machine and this page's key.")
      if (!ownLink) throw new Error("This device is not connected.")
      const request: KernelRequest = { ResolveKernelClientConnection: {
        kernel_ref: targetDaemonId, client_id: `local-ui:${publicKeyThumbprint}`, public_key_thumbprint: publicKeyThumbprint,
      } }
      const connection = readConnection(await ownLink.send(request))
      const daemonId = connection.target_daemon_id ?? targetDaemonId
      if (daemonId !== targetDaemonId) throw new Error("This device answered with another machine's connection.")
      return {
        relayUrl: connection.relay_url, relayToken: connection.relay_token, relayTokenExpiresAt: connection.token_expires_at!,
        target: { kernelRef: daemonId, daemonId, status: "online" },
      }
    },
    // Direct connections need a lease that Cloud gives to a signed-in browser; these links use the relay.
    localLease: async () => { throw new Error("A direct connection is not available from this page.") },
  }

  return {
    directory,
    relayAccess,
    ownMachineName(name: string) {
      if (name === ownName) return
      ownName = name
      changed()
    },
    /** Reads the machines over the page's link to its own kernel, whenever that link is ready and when the kernel says they changed. */
    useOwnLink<Link extends KernelLink>(link: Link): Link {
      ownLink = link
      link.onEvent(event => {
        if (event.event === "relay_status_changed") {
          const status = (event as { readonly status?: { readonly machine_alias?: unknown; readonly os_machine_name?: unknown } }).status
          const name = [status?.machine_alias, status?.os_machine_name].find((value): value is string => typeof value === "string" && Boolean(value.trim()))?.trim()
          if (name && name !== ownName) { ownName = name; changed() }
          return
        }
        if (cloud && event.event === "remote_machines_changed") { read++; apply(event) }
      })
      const close = link.close.bind(link)
      link.close = async () => { if (ownLink === link) ownLink = null; await close() }
      if (!cloud) return link
      const refresh = async () => {
        const mine = ++read
        // A kernel without an account refuses or lists nothing: the page then shows this device alone.
        const answer = await link.send(listMachinesRequest()).catch(() => null) as { RemoteMachinesListed?: unknown } | null
        if (mine === read && ownLink === link) apply(answer?.RemoteMachinesListed)
      }
      const start = async () => {
        await refresh()
        for (const ms of askAgainAfterMs) {
          if (others.length > 0) return
          await wait(ms)
          if (ownLink !== link) return
          if (others.length === 0) await refresh()
        }
      }
      link.onStatus(status => { if (status.state === "ready") void start() })
      if (link.status().state === "ready") void start()
      return link
    },
  }
}
