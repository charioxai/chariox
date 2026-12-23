import type { QueuedJob } from "@chariox/kernel-client/queued-jobs"

/** The current Room is supplied at the click, so a retained stripe cannot target a Room the person left. */
export async function performQueuedJobAction(client: { send<T>(request: unknown): Promise<T> }, sessionId: string, job: QueuedJob, action: "remote" | "stop"): Promise<void> {
  if (typeof sessionId !== "string" || !sessionId.trim()) throw Error("No active Room for this command action.")
  if (!job || typeof job.processId !== "string" || !job.processId.trim()) throw Error("The command is missing a process id.")
  if (action === "remote" && !job.remoteAvailable) throw Error("This command cannot run remotely.")
  const request = action === "remote" ? { RunSessionProcessRemotely: { session_id: sessionId, process_id: job.processId } } : { StopSessionProcesses: { session_id: sessionId, target: { kind: "process", process_id: job.processId } } }
  const reply = await client.send<Record<string, unknown>>(request)
  const expectedKey = action === "remote" ? "SessionProcessRemoteStarted" : "SessionProcessesStopped"
  if (!reply || typeof reply !== "object" || !Object.prototype.hasOwnProperty.call(reply, expectedKey) || !reply[expectedKey]) {
    throw Error("The kernel did not confirm the command action.")
  }
}
