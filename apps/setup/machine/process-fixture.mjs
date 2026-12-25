// Drill helpers for tests that start their own local processes.
import { createServer } from "node:net"
import { once } from "node:events"
export async function availablePort() {
  const s = createServer(); await new Promise(r => s.listen(0, "127.0.0.1", r))
  const p = s.address().port; await new Promise(r => s.close(r)); return p
}
// Pick a free consecutive loopback pair (port, port + 1) outside Linux's ephemeral range
// (32768..60999) so concurrent tests calling listen(0) cannot claim either port before Setup probes it.
const PAIR_MIN = 20000
const PAIR_MAX = 31998
export async function availablePortPair(excluded = new Set()) {
  const span = PAIR_MAX - PAIR_MIN + 1
  const start = PAIR_MIN + Math.floor(Math.random() * span)
  for (let offset = 0; offset < span; offset++) {
    const port = PAIR_MIN + ((start - PAIR_MIN + offset) % span)
    if (excluded.has(port) || excluded.has(port + 1)) continue
    const first = createServer()
    const firstOk = await new Promise(resolve => {
      first.once("error", () => resolve(false))
      first.listen({ host: "127.0.0.1", port, exclusive: true }, () => resolve(true))
    })
    if (!firstOk) continue
    const second = createServer()
    const secondOk = await new Promise(resolve => {
      second.once("error", () => resolve(false))
      second.listen({ host: "127.0.0.1", port: port + 1, exclusive: true }, () => resolve(true))
    })
    await new Promise(resolve => first.close(resolve))
    if (secondOk) {
      await new Promise(resolve => second.close(resolve))
      return port
    }
  }
  throw new Error(`no free loopback port pair available in ${PAIR_MIN}..${PAIR_MAX + 1}`)
}
export async function stopOwned(child) {
  if (child.exitCode !== null || child.signalCode !== null) return
  if (!Number.isSafeInteger(child.pid) || child.pid <= 1) throw new Error("refusing unsafe drill PID")
  const stopped = once(child, "close")
  child.kill("SIGTERM")
  await stopped
}
