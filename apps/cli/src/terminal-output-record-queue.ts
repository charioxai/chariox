// MP-08 / MP-10: bounded leading batches from panes/08-ttft-handoff.
type TerminalOutputRecordQueueOptions<TimerHandle, RecordValue> = {
  delayMs: number
  maxRecordsPerFlush?: number
  maxPendingRecords?: number
  scheduleTimer: (callback: () => void, delayMs: number) => TimerHandle
  clearTimer: (timer: TimerHandle) => void
  processRecords: (records: RecordValue[]) => void
  /** Process the first record after a quiet window at once; coalesce the rest. */
  nowMs?: () => number
}

export type TerminalOutputRecordQueue<RecordValue> = {
  queue(records: RecordValue[]): void
  flush(): void
  drain(): void
  clearTimer(): void
  pendingCount(): number
  hasPendingFlush(): boolean
}

function normalizePositiveLimit(value: number | undefined, invalidFallback: number): number {
  if (value === undefined || value === Number.POSITIVE_INFINITY) {
    return Number.POSITIVE_INFINITY
  }
  if (!Number.isFinite(value)) {
    return invalidFallback
  }
  return Math.max(1, Math.floor(value))
}

export function createTerminalOutputRecordQueue<TimerHandle, RecordValue>(
  options: TerminalOutputRecordQueueOptions<TimerHandle, RecordValue>,
): TerminalOutputRecordQueue<RecordValue> {
  let pendingTimer: TimerHandle | undefined
  let pendingRecords: RecordValue[] = []
  let lastProcessedAtMs = Number.NEGATIVE_INFINITY
  const delayMs = Number.isFinite(options.delayMs) && options.delayMs >= 0 ? options.delayMs : 0
  const maxRecordsPerFlush = normalizePositiveLimit(options.maxRecordsPerFlush, 1)
  const maxPendingRecords = normalizePositiveLimit(options.maxPendingRecords, Number.POSITIVE_INFINITY)

  const clearPendingTimer = () => {
    if (pendingTimer === undefined) {
      return
    }
    options.clearTimer(pendingTimer)
    pendingTimer = undefined
  }

  const flush = () => {
    clearPendingTimer()
    if (pendingRecords.length === 0) {
      return
    }
    const records = pendingRecords.splice(0, maxRecordsPerFlush)
    lastProcessedAtMs = options.nowMs?.() ?? lastProcessedAtMs
    options.processRecords(records)
    if (pendingRecords.length > 0) {
      scheduleFlush()
    }
  }

  const drain = () => {
    clearPendingTimer()
    while (pendingRecords.length > 0) {
      const records = pendingRecords.splice(0, maxRecordsPerFlush)
      lastProcessedAtMs = options.nowMs?.() ?? lastProcessedAtMs
      options.processRecords(records)
      clearPendingTimer()
    }
  }

  const scheduleFlush = () => {
    if (pendingTimer !== undefined) {
      return
    }
    pendingTimer = options.scheduleTimer(() => {
      pendingTimer = undefined
      flush()
    }, delayMs)
  }

  return {
    queue(records) {
      if (records.length === 0) {
        return
      }
      pendingRecords.push(...records)
      // A busy producer can outrun the delayed flush. Process overflow now so
      // the queue stays bounded without dropping transcript records.
      while (pendingRecords.length > maxPendingRecords) {
        flush()
      }
      // Leading edge: a quiet stream shows its first record without waiting
      // for the coalescing window (time to first text).
      if (options.nowMs && pendingTimer === undefined && options.nowMs() - lastProcessedAtMs >= delayMs) {
        flush()
        return
      }
      scheduleFlush()
    },
    flush,
    drain,
    clearTimer() {
      clearPendingTimer()
    },
    pendingCount() {
      return pendingRecords.length
    },
    hasPendingFlush() {
      return pendingTimer !== undefined
    },
  }
}
