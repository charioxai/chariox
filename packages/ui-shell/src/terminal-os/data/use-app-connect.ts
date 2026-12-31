// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1375: reading which of an installed App's credentials have no account, and connecting one (a Vault entry chosen by name, or a pasted token saved as a new entry).
import { useEffect, useState } from "react"
import { kernelConnectivity, type KernelId, type Navigator, type VaultEntry } from "@chariox/terminal-domain"
import { vaultEntriesResource } from "@chariox/terminal-domain/vault"
import { connectEntryOffers, connectFailureText, connectGrantRequest, createdEntryId, newConnectEntryRequest, readAppConnectNeeds, type AppConnectNeed } from "@chariox/terminal-domain/passkeys/app-connect"
import { appAccountGranted, listAppAccountsRequest } from "@chariox/terminal-domain/passkeys/app-install-follow"
import { notifyAppAccountsChanged } from "./use-app-link-readiness.js"
import { useResource } from "./use-resource.js"

/** The first credential of the installation that has no account yet; resets on target change and retries when the machine connects. */
export function useAppConnectNeed(navigator: Navigator, kernelId: KernelId, installationId: string) {
  const [needs, setNeeds] = useState<readonly AppConnectNeed[]>([])
  useEffect(() => {
    let ended = false
    let inFlight = false
    setNeeds([])
    const isConnected = () => {
      const kernels = navigator.kernels?.get?.()
      if (!kernels?.byId) return true
      const kernel = kernels.byId[kernelId]
      return Boolean(kernel && kernelConnectivity(kernel)?.state === "connected")
    }
    const read = () => {
      if (ended || inFlight) return
      inFlight = true
      // The shared connection answers one question; an unreadable answer claims nothing.
      Promise.resolve()
        .then(() => navigator.requestKernel(kernelId, listAppAccountsRequest(installationId)))
        .then(answer => { if (!ended) setNeeds(readAppConnectNeeds(answer, installationId) ?? []) }, () => undefined)
        .finally(() => { inFlight = false })
    }
    let wasConnected = isConnected()
    if (wasConnected) read()
    const stop = navigator.kernels?.subscribe?.(() => {
      const nowConnected = isConnected()
      const becameConnected = nowConnected && !wasConnected
      wasConnected = nowConnected
      if (becameConnected) read()
    })
    return () => { ended = true; stop?.() }
  }, [navigator, kernelId, installationId])
  return { need: needs[0], connected: () => setNeeds(previous => previous.slice(1)) }
}

/** The machine's Vault entries made for the service, and the connect: returns null on success or a plain-language failure message. */
export function useAppConnectForm(navigator: Navigator, kernelId: KernelId, installationId: string, name: string, need: AppConnectNeed) {
  const entries = useResource(vaultEntriesResource, kernelId, undefined)
  useEffect(() => navigator.watchKernelResource(kernelId, vaultEntriesResource, undefined, {}, () => {}), [navigator, kernelId])
  const offers: readonly VaultEntry[] = entries.state === "data" ? connectEntryOffers(entries.data, need) : []
  const connect = async (entryId: string, token: string): Promise<string | null> => {
    let made: string | null = null
    try {
      let chosen = entryId
      if (!chosen) {
        const created = await navigator.requestKernel(kernelId, newConnectEntryRequest(need, `${name} token`, token.trim()))
        made = createdEntryId(created)
        if (!made) return connectFailureText(need.host, created)
        chosen = made
      }
      const granted = await navigator.requestKernel(kernelId, connectGrantRequest(installationId, need, chosen))
      if (appAccountGranted(granted, installationId, { account: need.credential, credential: need.credential, host: need.host, allow: need.allow, vaultEntry: chosen })) {
        notifyAppAccountsChanged(kernelId, installationId)
        return null
      }
      if (made) await navigator.requestKernel(kernelId, { OwnerVault: { action: "delete", id: made } }).catch(() => undefined)
      return connectFailureText(need.host, granted)
    } catch (error) {
      if (made) await navigator.requestKernel(kernelId, { OwnerVault: { action: "delete", id: made } }).catch(() => undefined)
      return connectFailureText(need.host, error)
    }
  }
  return { offers, connect }
}
