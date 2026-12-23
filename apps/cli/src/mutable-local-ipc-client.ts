import type { KernelEvent } from "@chariox/kernel-client/kernel-events"

import type { LocalIpcClient, RelaySubscriptionDiagnostic } from "./ipc.js"

type KernelEventHandler = (event: KernelEvent) => void

export type MutableLocalIpcClient = LocalIpcClient & {
  onClientChanged: (handler: () => void) => () => void
  currentClient: () => LocalIpcClient
  replaceClient: (nextClient: LocalIpcClient) => Promise<void>
  swapClient: (nextClient: LocalIpcClient) => LocalIpcClient
}

export type MutableLocalIpcClientPivot = {
  commit: () => Promise<void>
  rollback: () => Promise<void>
}

export function beginMutableLocalIpcClientPivot(
  client: MutableLocalIpcClient,
  nextClient: LocalIpcClient,
): MutableLocalIpcClientPivot {
  const previousClient = client.swapClient(nextClient)
  let settled = false
  return {
    commit: async () => {
      if (settled) return
      settled = true
      if (client.currentClient() !== previousClient) {
        await previousClient.close()
      }
    },
    rollback: async () => {
      if (settled) return
      settled = true
      const currentClient = client.currentClient()
      if (currentClient === nextClient) {
        const replacedClient = client.swapClient(previousClient)
        await replacedClient.close()
      } else if (currentClient !== previousClient) {
        await previousClient.close()
      }
    },
  }
}

export function createMutableLocalIpcClient(initialClient: LocalIpcClient): MutableLocalIpcClient {
  let currentClient = initialClient
  const clientChangedHandlers = new Set<() => void>()
  const handlers = new Set<{ handler: KernelEventHandler; dispose: () => void }>()
  const diagnostics = new Set<{ handler: (value: RelaySubscriptionDiagnostic) => void; dispose: () => void }>()

  const bindHandler = (handler: KernelEventHandler) => currentClient.onKernelEvent(handler)

  const proxy = {
    get socketPath() {
      return currentClient.socketPath
    },
    onClientChanged(handler: () => void) {
      clientChangedHandlers.add(handler)
      return () => { clientChangedHandlers.delete(handler) }
    },
    currentClient: () => currentClient,
    async replaceClient(nextClient: LocalIpcClient) {
      if (nextClient === currentClient) {
        return
      }
      const previousClient = proxy.swapClient(nextClient)
      await previousClient.close()
    },
    swapClient(nextClient: LocalIpcClient) {
      if (nextClient === currentClient) {
        return currentClient
      }
      const previousClient = currentClient
      for (const entry of handlers) {
        entry.dispose()
      }
      for (const entry of diagnostics) entry.dispose()
      currentClient = nextClient
      for (const entry of diagnostics) entry.dispose = currentClient.onRelaySubscriptionDiagnostic(entry.handler)
      for (const entry of handlers) {
        entry.dispose = bindHandler(entry.handler)
      }
      for (const handler of [...clientChangedHandlers]) handler()
      return previousClient
    },
    retainForRelayRenewal() { return currentClient.retainForRelayRenewal() },
    startRelayAuthRenewal(...args: Parameters<LocalIpcClient["startRelayAuthRenewal"]>) { return currentClient.startRelayAuthRenewal(...args) },
    invalidateRelayAuthorization(error: unknown) { currentClient.invalidateRelayAuthorization(error) },
    prioritizeInteractiveDisplay() { return currentClient.prioritizeInteractiveDisplay() },
    isReceivingKernelResponse() { return currentClient.isReceivingKernelResponse() },
    supportsKernelEvents() {
      return currentClient.supportsKernelEvents()
    },
    getRelayClientIdentity() {
      return currentClient.getRelayClientIdentity()
    },
    isLocalDirectTransport() {
      return currentClient.isLocalDirectTransport()
    },
    isRelayTransport() {
      return currentClient.isRelayTransport()
    },
    getManagedTargetResourceTelemetry(...args: Parameters<LocalIpcClient["getManagedTargetResourceTelemetry"]>) {
      return currentClient.getManagedTargetResourceTelemetry(...args)
    },
    send<TResponse>(request: unknown): Promise<TResponse> {
      return currentClient.send<TResponse>(request)
    },
    requestStats() {
      return currentClient.requestStats()
    },
    subscribeToKernelEvents(sessionId: string, attachmentId: string): Promise<void> {
      return currentClient.subscribeToKernelEvents(sessionId, attachmentId)
    },
    subscribeToRoomList(): Promise<void> {
      return currentClient.subscribeToRoomList()
    },
    unsubscribeFromKernelEvents(): Promise<void> {
      return currentClient.unsubscribeFromKernelEvents()
    },
    restartKernelEventStream(): Promise<void> {
      return currentClient.restartKernelEventStream()
    },
    onRelaySubscriptionDiagnostic(handler: (value: RelaySubscriptionDiagnostic) => void) {
      const entry = { handler, dispose: currentClient.onRelaySubscriptionDiagnostic(handler) }
      diagnostics.add(entry)
      return () => {
        if (!diagnostics.delete(entry)) return
        entry.dispose()
      }
    },
    onKernelEvent(handler: KernelEventHandler) {
      const entry = { handler, dispose: bindHandler(handler) }
      handlers.add(entry)
      return () => {
        if (!handlers.delete(entry)) return
        entry.dispose()
      }
    },
    close(): Promise<void> {
      return currentClient.close()
    },
    destroy(): void {
      currentClient.destroy()
    },
  } satisfies Pick<LocalIpcClient, keyof LocalIpcClient> & {
    onClientChanged: (handler: () => void) => () => void
    currentClient: () => LocalIpcClient
    replaceClient: (nextClient: LocalIpcClient) => Promise<void>
    swapClient: (nextClient: LocalIpcClient) => LocalIpcClient
  }

  return proxy as MutableLocalIpcClient
}
