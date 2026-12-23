// SPDX-License-Identifier: AGPL-3.0-only
// Run from the repository with CHARIOX_EXEC_{HOME,EVIDENCE,KERNEL,RELAY,CLI} set to absolute paths.
// Two disposable kernels and a scoped relay, child processes of this script (run it in its own systemd unit).
// Queue row 635: the answer that carries a one-command kernel terminal's end is lost to a relay drop, and the
// reader's retry of that same read still finds the command's exit code (the kernel removes the terminal only when a
// read starts past the end it already answered).
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { readFile, writeFile } from 'node:fs/promises'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { setTimeout as delay } from 'node:timers/promises'
import { Fixture, until } from './fixture.mjs'

const json = result => { try { return JSON.parse(result.stdout) } catch { return null } }

export function assertTerminalRemoved(listed, id) {
  assert.equal(listed.code, 0, `terminal list failed (code ${listed.code}): ${listed.stderr ?? ''}`)
  const parsed = json(listed)
  assert.ok(Array.isArray(parsed?.terminals), `terminal list did not return a terminals array: ${listed.stdout}`)
  assert.equal(
    parsed.terminals.some(t => t?.terminal_id === id),
    false,
    `the reader asked past the end it was told: terminal ${id} must be gone`,
  )
}

async function main() {
const envPath = name => path.resolve(process.env[`CHARIOX_EXEC_${name}`])

const fixture = new Fixture({
  home: envPath('HOME'), evidence: envPath('EVIDENCE'), kernelBinary: envPath('KERNEL'),
  relayBinary: envPath('RELAY'), cliBinary: envPath('CLI'),
})
const results = []

function native(args) {
  const split = args.includes('--') ? args.indexOf('--') : args.length
  const child = spawn(fixture.cliBinary, [...args.slice(0, split), '--socket', fixture.envs.A.CHARIOX_DAEMON_SOCKET, ...args.slice(split)], { env: fixture.envs.A, stdio: ['ignore', 'pipe', 'pipe'] })
  const stdout = [], stderr = []
  child.stdout.on('data', chunk => stdout.push(chunk))
  child.stderr.on('data', chunk => stderr.push(chunk))
  child.finished = new Promise((resolve, reject) => {
    const timer = setTimeout(() => child.kill('SIGKILL'), 300_000)
    child.once('error', reject)
    child.once('close', code => { clearTimeout(timer); resolve({ code, stdout: Buffer.concat(stdout).toString(), stderr: Buffer.concat(stderr).toString() }) })
  })
  return child
}
const run = async args => native(args).finished
const terminal = (verb, id, ...rest) => ['terminal', verb, '--kernel', fixture.target, '--terminal', id, ...rest]
const exitCodeOf = page => page?.terminal?.status?.state === 'ended' ? page.terminal.status.outcome.exit_code : undefined

// The relay link dropped and restored by stopping the relay process this script started, by its exact PID.
let relay
let relays = 0
async function dropLink() {
  relay.kill('SIGTERM')
  await relay.done
  relay = undefined
}
async function restoreLink() {
  await fixture.launch(`relay-again-${++relays}`, fixture.relayBinary, {
    PATH: process.env.PATH, HOME: fixture.home, CHARIOX_HOME: path.join(fixture.home, 'relay'),
    CHARIOX_RELAY_HOST: '127.0.0.1', CHARIOX_RELAY_PORT: String(fixture.ports.relay),
    CHARIOX_RELAY_SCOPED_ISSUER: fixture.issuer, ...fixture.testIssuer.env,
  })
  relay = fixture.children.at(-1).child
  for (const name of ['A', 'B']) await until(async () => { try { return (await fixture[name].send({ RelayStatus: null })).RelayStatus.status.connected } catch { return false } }, `kernel ${name} back on the relay`, 120_000)
}

async function cell(id, exercise) {
  try { results.push({ id, status: 'PASS', ...await exercise() }) }
  catch (error) {
    results.push({ id, status: 'FAIL', message: String(error.message).slice(0, 1500), ...(error.evidence ?? {}) })
    if (!relay) await restoreLink().catch(() => undefined)
  }
  await writeFile(path.join(fixture.evidence, 'results.json'), JSON.stringify(results, null, 2) + '\n')
  console.log(id, results.at(-1).status, results.at(-1).message ?? '')
}

try {
  await fixture.start()
  await fixture.grant()
  relay = fixture.children.find(entry => entry.name === 'relay').child
  const started = path.join(fixture.home, 'B', 'work', 'd1-started')

  await cell('D1-end-answer-lost-to-a-drop', async () => {
    const evidence = {}
    const opened = await run(['terminal', 'open', '--kernel', fixture.target, '--', 'sh', '-c',
      `echo x >> '${started}'; printf 'first\\nlast\\n'; sleep 20; exit 7`])
    const id = json(opened)?.terminal?.terminal_id
    assert.ok(id, `terminal opened: ${JSON.stringify(opened)}`)
    evidence.terminal = id
    // The reader has every byte while the command still runs.
    let text = ''
    let offset = 0
    await until(async () => {
      const page = json(await run(terminal('read', id, '--since', String(offset))))
      if (!page) return false
      text += page.text
      offset = page.next_offset
      return text.includes('last')
    }, 'the output read while the command runs', 30_000)
    evidence.output = text
    evidence.end_offset = offset
    // This read waits on the target for the end; the relay goes before the answer can come back.
    const waiting = native(terminal('read', id, '--since', String(offset), '--wait-ms', '120000'))
    await delay(3_000)
    const droppedAt = Date.now()
    await dropLink()
    await delay(30_000)
    await restoreLink()
    evidence.outage_seconds = Math.round((Date.now() - droppedAt) / 1000)
    const lost = await waiting.finished
    evidence.lost_read = { code: lost.code, stdout: lost.stdout.trim().slice(0, 400), stderr: lost.stderr.trim().slice(0, 400) }
    assert.equal(exitCodeOf(json(lost)), undefined, `the waiting read got its answer through the drop: ${JSON.stringify(evidence.lost_read)}`)
    // The reader asks again from the same offset.
    const retry = await run(terminal('read', id, '--since', String(offset)))
    evidence.retry = { code: retry.code, stdout: retry.stdout.trim().slice(0, 600), stderr: retry.stderr.trim().slice(0, 400) }
    const page = json(retry)
    if (retry.code !== 0 || exitCodeOf(page) !== 7) throw Object.assign(new Error(`retry lost the end: ${JSON.stringify(evidence.retry)}`), { evidence })
    assert.equal(page.text, '', 'no byte twice')
    assert.equal(text.replace(/\r/g, ''), 'first\nlast\n', 'full output')
    assert.equal((await readFile(started, 'utf8')).split('\n').filter(Boolean).length, 1, 'the command ran once')
    const listed = await run(['terminal', 'list', '--kernel', fixture.target])
    evidence.terminals_after = listed.stdout.trim().slice(0, 400)
    assertTerminalRemoved(listed, id)
    return { exit: exitCodeOf(page), ...evidence }
  })

  if (results.some(row => row.status !== 'PASS')) process.exitCode = 1
} finally {
  await fixture.cleanup()
}
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  await main()
}
