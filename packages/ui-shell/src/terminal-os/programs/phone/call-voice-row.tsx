// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Which voice the person's agent has on calls: a live voice model, or speech to text, the agent and the machine's own voice.
import { memo, useEffect, useState } from "react"
import { deviceLockResource, type DataStore, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { useOptionalDataStore } from "../../data/data-context.js"
import { readLastLiveVoiceFailure } from "../../data/live-voice.js"
import { useOptionalResource } from "../../data/use-resource.js"
import { LiveVoiceRow } from "../../live-voice-row.js"
import { reportUiError } from "../../ui-error.js"

interface CachedLiveFailure {
  readonly openCalls: number
  readonly value: string | null
}

interface LiveFailureStoreBucket {
  epoch: number
  retired: boolean
  byNavigator: WeakMap<object, Map<KernelId, CachedLiveFailure>>
  readonly retireListeners: Set<() => void>
  readonly settleListeners: Set<() => void>
}

const failureStoreBuckets = new WeakMap<DataStore, LiveFailureStoreBucket>()
const standaloneLiveFailureCache = new WeakMap<object, Map<KernelId, CachedLiveFailure>>()

function failureBucketForStore(store: DataStore): LiveFailureStoreBucket {
  let bucket = failureStoreBuckets.get(store)
  if (!bucket) {
    bucket = { epoch: 0, retired: false, byNavigator: new WeakMap(), retireListeners: new Set(), settleListeners: new Set() }
    failureStoreBuckets.set(store, bucket)
    store.onRetired(() => {
      const signedOut = typeof store.principal === "function" ? store.principal() === null : true
      bucket!.epoch += 1
      bucket!.retired = signedOut
      bucket!.byNavigator = new WeakMap()
      for (const onRetire of [...bucket!.retireListeners]) onRetire()
      if (!signedOut) {
        for (const onSettle of [...bucket!.settleListeners]) onSettle()
      }
    })
    store.onSettledAfterRetirement(() => {
      bucket!.retired = false
      for (const onSettle of [...bucket!.settleListeners]) onSettle()
    })
  }
  return bucket
}

function resolveFailureStore(contextStore: DataStore | null, navigator: object): DataStore | null {
  if (contextStore) return contextStore
  const candidate = (navigator as { readonly data?: DataStore }).data
  return candidate && typeof candidate.onRetired === "function" ? candidate : null
}

function readCachedLiveFailure(store: DataStore | null, navigator: object, kernelId: KernelId, openCalls: number): string | null {
  if (store && failureBucketForStore(store).retired) return null
  const map = store ? failureBucketForStore(store).byNavigator : standaloneLiveFailureCache
  const cached = map.get(navigator)?.get(kernelId)
  // Only reuse a cached failure while the call count has not changed; a new/ended call (0 -> 1 -> 0) invalidates it.
  return cached && cached.openCalls === openCalls ? cached.value : null
}

function writeCachedLiveFailure(store: DataStore | null, navigator: object, kernelId: KernelId, openCalls: number, value: string | null, expectedEpoch?: number): void {
  if (store && (failureBucketForStore(store).retired || (expectedEpoch !== undefined && failureBucketForStore(store).epoch !== expectedEpoch))) return
  const map = store ? failureBucketForStore(store).byNavigator : standaloneLiveFailureCache
  let byKernel = map.get(navigator)
  if (!byKernel) {
    byKernel = new Map()
    map.set(navigator, byKernel)
  }
  byKernel.set(kernelId, { openCalls, value })
}

/** Why the live voice did not talk in the last call of the agent, in the machine's words; null when it did or was not tried. */
function useLastLiveFailure(navigator: Pick<Navigator, "requestKernel">, kernelId: KernelId, openCalls: number): string | null {
  const store = resolveFailureStore(useOptionalDataStore(), navigator)
  const activeEpoch = store ? failureBucketForStore(store).epoch : 0
  const [retired, setRetired] = useState(() => (store ? failureBucketForStore(store).retired : false))
  const [retireEpoch, setRetireEpoch] = useState(activeEpoch)
  const lockView = useOptionalResource(deviceLockResource, kernelId, undefined)
  const deviceLocked = lockView.state === "data" && lockView.data.enforced_for_client && (lockView.data.locked || lockView.data.chariox_locked)
  const [entry, setEntry] = useState<{
    readonly store: DataStore | null
    readonly epoch: number
    readonly navigator: object
    readonly kernelId: KernelId
    readonly openCalls: number
    readonly value: string | null
  }>(() => ({
    store,
    epoch: activeEpoch,
    navigator,
    kernelId,
    openCalls,
    value: readCachedLiveFailure(store, navigator, kernelId, openCalls),
  }))
  useEffect(() => {
    setRetired(store ? failureBucketForStore(store).retired : false)
    setRetireEpoch(store ? failureBucketForStore(store).epoch : 0)
    if (!store) return
    const bucket = failureBucketForStore(store)
    const onRetire = () => {
      setRetired(true)
      setRetireEpoch(bucket.epoch)
      setEntry({ store, epoch: bucket.epoch, navigator, kernelId, openCalls, value: null })
    }
    const onSettle = () => {
      setRetired(false)
    }
    bucket.retireListeners.add(onRetire)
    bucket.settleListeners.add(onSettle)
    return () => {
      bucket.retireListeners.delete(onRetire)
      bucket.settleListeners.delete(onSettle)
    }
  }, [store, navigator, kernelId, openCalls])
  useEffect(() => {
    if (retired) return
    let current = true
    const startEpoch = store ? failureBucketForStore(store).epoch : 0
    // Moving to a new openCalls count (e.g. a call starts or ends) clears the prior pre-call failure at once.
    const existing = (store ? failureBucketForStore(store).byNavigator : standaloneLiveFailureCache).get(navigator)?.get(kernelId)
    if (existing && existing.openCalls !== openCalls) {
      writeCachedLiveFailure(store, navigator, kernelId, openCalls, null, startEpoch)
      setEntry({ store, epoch: startEpoch, navigator, kernelId, openCalls, value: null })
    }
    void readLastLiveVoiceFailure(navigator, kernelId).then(resolved => {
      if (store && (failureBucketForStore(store).retired || failureBucketForStore(store).epoch !== startEpoch)) return
      writeCachedLiveFailure(store, navigator, kernelId, openCalls, resolved, startEpoch)
      if (current) {
        setEntry(previous => (
          previous.store === store
          && previous.epoch === startEpoch
          && previous.navigator === navigator
          && previous.kernelId === kernelId
          && previous.openCalls === openCalls
          && previous.value === resolved
            ? previous
            : { store, epoch: startEpoch, navigator, kernelId, openCalls, value: resolved }
        ))
      }
    }).catch((error: unknown) => {
      if (current && (!store || failureBucketForStore(store).epoch === startEpoch)) reportUiError("call.history", error)
    })
    return () => { current = false }
  }, [store, navigator, kernelId, openCalls, retired, retireEpoch])
  if (retired || deviceLocked) return null
  return entry.store === store
    && entry.epoch === activeEpoch
    && entry.navigator === navigator
    && entry.kernelId === kernelId
    && entry.openCalls === openCalls
    ? entry.value
    : readCachedLiveFailure(store, navigator, kernelId, openCalls)
}

export const CallVoiceRow = memo(function CallVoiceRow({ navigator, kernelId, machineName, openVault, openCalls }: {
  readonly navigator: Pick<Navigator, "requestKernel">
  readonly kernelId: KernelId
  readonly machineName?: string | null | undefined
  readonly openVault?: (() => void) | undefined
  readonly openCalls: number
}) {
  const failure = useLastLiveFailure(navigator, kernelId, openCalls)
  return <LiveVoiceRow
    scope="call"
    label="Agent voice in calls"
    failureMessage="Couldn’t change the agent’s voice in calls"
    noteAttr="data-call-agent-voice-note"
    unlockAction="unlock-call-voice-vault"
    navigator={navigator}
    kernelId={kernelId}
    machineName={machineName}
    openVault={openVault}
    lastCallFailure={failure}
  />
})
