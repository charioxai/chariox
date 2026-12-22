import type { SessionProcess, SessionProcessState } from "./kernel-events.js"

/** A command of an agent that waits for room: one queued-job row in its pane. */
export type QueuedJob = {
  processId: string
  command: string
  /** What it waits for, e.g. "waiting for memory, 2nd in line". */
  wait: string
  /** The expected need and what is free, when the kernel knows them. */
  detail: string | null
  remoteAvailable?: boolean
  estimate?: SessionProcess["estimate"]
  rate?: string
  rateDetail?: string
}

type Waiting = Exclude<SessionProcessState, { kind: "running" }>

function compareFinite(a: number, b: number): number {
  const fa = Number.isFinite(a)
  const fb = Number.isFinite(b)
  if (fa && fb) return a - b
  if (fa) return -1
  if (fb) return 1
  return 0
}

/** The agent's waiting commands in line order: held commands first by place in
 * line, then paused commands. A row leaves when its command runs. */
export function queuedJobsForAgent(processes: readonly SessionProcess[] | undefined, agentId: string | null | undefined): QueuedJob[] {
  if (!agentId) return []
  const order = (state: Waiting) => [state.kind === "held" ? 0 : 1, state.position] as const
  return (processes ?? [])
    .filter((row): row is SessionProcess & { state: Waiting } => row.owner.kind === "agent" && row.owner.id === agentId && row.state?.kind !== undefined && row.state.kind !== "running")
    .sort((a, b) => {
      const [x, y] = [order(a.state), order(b.state)]
      return (x[0] - y[0]) || compareFinite(x[1], y[1]) || compareFinite(a.pid, b.pid)
    })
    .map(row => ({
      processId: row.process_id,
      command: row.state.command_line || row.command,
      wait: `${queuedJobWaitLabel(row.state)}${"remote_refusal" in row && row.remote_refusal === "no_capacity" ? " · no VM free" : ""}`,
      detail: `Needs about ${gigabytes(row.state.need_bytes)}; ${gigabytes(row.state.free_bytes)} free`,
      ...(row.remote_available ? { remoteAvailable: true, ...(row.estimate ? { estimate: row.estimate, ...queuedJobRate(row.estimate) } : {}) } : {}),
    }))
}

export function queuedJobWaitLabel(state: Waiting): string {
  const position = Number.isFinite(state.position) ? Math.max(1, Math.trunc(state.position)) : 1
  const place = state.position === 1 ? `needs ${gigabytes(state.need_bytes)}` : `${ordinal(position)} in line`
  if (state.kind === "paused" && state.reason === "memory") return "paused at the memory limit"
  return `waiting for ${state.reason === "disk" ? "disk space" : "memory"}, ${place}`
}

export function queuedJobRate(estimate: NonNullable<SessionProcess["estimate"]>): { rate: string; rateDetail: string } {
  const money = (amount: number) => {
    const safe = Number.isFinite(amount) && amount >= 0 ? amount : 0
    try {
      return new Intl.NumberFormat("en-US", { style: "currency", currency: estimate.currency, maximumSignificantDigits: 2 }).format(safe)
    } catch {
      const code = typeof estimate.currency === "string" && estimate.currency.trim() ? estimate.currency.trim() : "USD"
      return `${safe.toFixed(2)} ${code}`
    }
  }
  const amount = Number.isFinite(estimate.amount_micros) && estimate.amount_micros >= 0 ? estimate.amount_micros / 1_000_000 : 0
  const rate = estimate.kind === "estimate" && amount < 0.01 ? `< ${money(0.01)}` : money(amount)
  const memoryGb = Number.isFinite(estimate.memory_mib) && estimate.memory_mib > 0 ? Math.max(1, Math.ceil(estimate.memory_mib / 1024)) : 1
  const memory = `${memoryGb} GB`
  const minutes = typeof estimate.minutes === "number" && Number.isFinite(estimate.minutes) && estimate.minutes >= 0
    ? `, about ${Math.round(estimate.minutes)} min`
    : ""
  return estimate.kind === "estimate"
    ? { rate: `≈ ${rate}`, rateDetail: `About ${rate} on a VM (${memory}${minutes})` }
    : { rate: `${rate}/min`, rateDetail: `No estimate yet: a ${memory} VM costs ${rate} a minute` }
}

function gigabytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "1 GB"
  return `${Math.max(1, Math.round(bytes / 2 ** 30))} GB`
}

function ordinal(n: number): string {
  const whole = Number.isFinite(n) ? Math.max(1, Math.trunc(n)) : 1
  const tens = whole % 100
  const suffix = tens >= 11 && tens <= 13 ? "th" : ({ 1: "st", 2: "nd", 3: "rd" } as Record<number, string>)[whole % 10] ?? "th"
  return `${whole}${suffix}`
}
