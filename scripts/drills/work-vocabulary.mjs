// Row 816 (local protocol 1023): agents and people see work, not tasks. Drives a real private kernel and its dev-stub
// provider: the Room snapshot carries `agent_work`, the agent tools take `work_id` and answer the renamed keys, the shared
// shell's `session work` and `stop work` reach the kernel, every work entry an agent or `session work` reads is named
// `work_id` (never `task_id`, never under `tasks`), and the cancelled agent reads `work_cancelled`. The Room snapshot's
// work and wakes, a timer's inbox event and a sub-agent's child_finished event say work_id too, never a task key; finished
// work and its Room notice say completed, never done.
// Usage: node scripts/drills/work-vocabulary.mjs <kernel binary> <expected host> <private state parent> [evidence dir]
// Run on a dedicated test host with the shared kernel client built.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdir, mkdtemp, open, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:net'
import { hostname } from 'node:os'
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { bindProviderMcpFixture, PROVIDER_MCP_FIXTURE_MODEL as model } from '../../apps/cli/scripts/lib/provider-mcp-fixture.mjs'
import { LocalIpcClient } from '../../packages/kernel-client/dist/ipc.js'
import * as requests from '../../packages/kernel-client/dist/ipc-requests.js'
import { createDefaultShellContext, parseShellCommand } from '../../packages/kernel-client/dist/shell-core.js'
import { executeShellCommand } from '../../packages/kernel-client/dist/shell-executor.js'

const [binary, expectedHost, stateParent, evidence] = process.argv.slice(2)
assert(binary && hostname() === expectedHost, 'usage: work-vocabulary.mjs <binary> <host> <state parent> [evidence dir]')
assert(stateParent?.startsWith('/root/.chariox/dev/'), 'private lane state required')
await mkdir(stateParent, { recursive: true, mode: 0o700 })
const root = await mkdtemp(join(stateParent, 'cell-'))
const ports = []
for (let i = 0; i < 5; i++) {
  const server = createServer()
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  ports.push(server.address().port)
  await new Promise(resolve => server.close(resolve))
}
const env = {
  PATH: process.env.PATH,
  HOME: join(root, 'home'),
  TMPDIR: join(root, 'tmp'),
  SHELL: '/bin/bash',
  IS_SANDBOX: '1',
  CHARIOX_PROVIDER_DEV_STUB: '1',
  CHARIOX_ROOM_AGENT_TOOLS: '1',
  CHARIOX_HOME: join(root, 'chariox'),
  CHARIOX_LOG_DIR: join(root, 'logs'),
  CHARIOX_SESSION_HISTORY_DIR: join(root, 'history'),
  CHARIOX_DAEMON_SOCKET: join(root, 'kernel.sock'),
  CHARIOX_DAEMON_ALIAS: 'private-work-vocabulary',
  CHARIOX_KERNEL_PORT: String(ports[0]),
  CHARIOX_MCP_PORT: String(ports[1]),
  CHARIOX_OPENCODE_PORT: String(ports[2]),
  CHARIOX_CODEX_PORT: String(ports[3]),
  CHARIOX_KERNEL_BROWSER_PORT: String(ports[4]),
}
const workspace = join(root, 'work')
for (const path of [env.HOME, env.TMPDIR, env.CHARIOX_HOME, workspace]) await mkdir(path, { mode: 0o700 })
await writeFile(join(env.CHARIOX_HOME, 'config.toml'), `
[credential_vault]
backend = "chariox_encrypted"
path = "${env.CHARIOX_HOME}/vault.json"
unlock_policy = "kernel_init"
[state]
path = "${env.CHARIOX_HOME}/state.db"
`, { mode: 0o600 })

const log = await open(join(root, 'kernel.log'), 'w', 0o600)
const kernel = spawn(binary, [], { env, stdio: ['ignore', log.fd, log.fd] })
const finished = new Promise((resolve, reject) => { kernel.once('exit', resolve); kernel.once('error', reject) })
const client = new LocalIpcClient(`ws://127.0.0.1:${ports[0]}/kernel`, { localAuthEnvironment: env, controlRequestRetryDeadlineMs: 1000 })
const rpc = async request => {
  const result = await client.send(request)
  assert(!result.Error, result.Error?.message)
  return result
}
async function until(probe, reason, ms = 30_000) {
  const end = Date.now() + ms
  while (Date.now() < end) {
    assert(kernel.exitCode === null && kernel.signalCode === null, 'private kernel exited')
    const result = await probe()
    if (result) return result
    await delay(200)
  }
  throw Error(`Timed out waiting for ${reason}`)
}
const transcript = []
const shell = async (context, line) => {
  const result = await executeShellCommand(parseShellCommand(line), context, { client })
  transcript.push(`$ ${line}\n${result.message}\n`)
  return result
}

try {
  await until(() => rpc({ RelayStatus: null }).then(r => r.RelayStatus, () => null), 'kernel')
  const { session, agent } = (await rpc({
    CreateSession: {
      workspace_id: workspace, worktree_id: workspace, alias: 'work-vocabulary',
      agent_defaults: { provider: 'dev-stub', model, account_profile: 'default', permission_level: 'yolo' },
    },
  })).SessionCreated
  const room = session.id
  const attachment = (await rpc({
    AttachToSession: { session_id: room, client_id: 'work-owner', capability_level: 'FullTerminal' },
  })).SessionAttached.attachment.id
  // A stopped turn ends its dev-stub provider run, so the next turn gets a new one.
  let runId = null
  const launchFixture = async () => {
    // The Stop ends the previous run a moment later; launching before then would hand back the ending run.
    if (runId) await until(async () => { const r = Object.values(await rpc(requests.getProviderRunRequest(runId)))[0]; return (r.provider_run ?? r).state !== 'Running' }, 'stopped run ended')
    const launch = await rpc(requests.launchProviderRunsRequest([{
      sessionId: room, provider: 'dev-stub', accountProfile: 'default', model, effort: 'low',
      agentId: agent.id, native: { nativeTui: true },
    }], 1))
    const id = runId = launch.ProviderRunsLaunchAccepted.provider_runs[0].provider_run.id
    const run = await until(async () => {
      const result = Object.values(await rpc(requests.getProviderRunRequest(id)))[0]
      const r = result.provider_run ?? result
      if (r.state === 'Running') return r
    }, 'dev-stub provider')
    return bindProviderMcpFixture(run, {
      client: { send: rpc, subscribeToKernelEvents: (...a) => client.subscribeToKernelEvents(...a), onKernelEvent: client.onKernelEvent.bind(client) },
      requests, sessionId: room, attachmentId: attachment,
    }).fixtureMcp
  }
  let fixtureMcp = await launchFixture()
  const working = async () => {
    const state = (await rpc({ GetSessionState: { session_id: room } })).SessionState
    const snapshot = state.session ?? state
    assert.equal(snapshot.agent_tasks, undefined, 'the Room snapshot has no agent_tasks')
    return (snapshot.agent_work ?? []).find(t => t.agent_id === agent.id && t.state === 'working')
  }
  await rpc(requests.submitPromptRequest(room, attachment, agent.id, 'Keep this fixture turn open.', []))
  const work = await until(working, 'working agent_work entry')
  const taskKeys = value => JSON.stringify(value).match(/"[a-z_]*task[a-z_]*":/g) ?? []
  const shown = {}
  {
    const snapshot = (await rpc({ GetSessionState: { session_id: room } })).SessionState
    assert.deepEqual(taskKeys(snapshot.session.agent_work), [], 'the Room snapshot names its work work_id')
    shown.room = snapshot.session.agent_work.find(w => w.work_id === work.work_id)
  }
  console.log(`W1 PASS: the Room snapshot lists the agent's work as agent_work (${work.work_id}), with no task key.`)

  const call = async (name, args) => {
    const response = await fixtureMcp.call('tools/call', { name, arguments: args }, { rawEnvelope: true, timeoutMs: 40_000 })
    const error = response.error?.message ?? (response.result?.isError ? response.result.content.find(b => b.type === 'text')?.text : null)
    return error ? { error } : { page: JSON.parse(response.result.content.find(b => b.type === 'text').text) }
  }
  const turn = { work_id: work.work_id, origin_prompt_id: work.prompt_id }
  const roster = await call('chariox.list_session_agents', {})
  assert(!roster.error, roster.error)
  assert(Array.isArray(roster.page.agent_work) && 'next_work_cursor' in roster.page && !('agent_tasks' in roster.page))
  assert(roster.page.agent_work.some(w => w.work_id === work.work_id), JSON.stringify(roster.page.agent_work))
  assert(roster.page.agent_work.every(w => !('task_id' in w)), 'agent_work entries name work_id, never task_id')
  const one = await call('chariox.list_session_agents', { work_id: work.work_id })
  assert.equal(one.page?.work_id, work.work_id, one.error)
  const listed = await call('chariox.events.subscriptions', turn)
  assert(!listed.error, listed.error)
  assert('work' in listed.page && Array.isArray(listed.page.other_work) && 'next_other_work_cursor' in listed.page)
  assert(!('task' in listed.page) && !('other_tasks' in listed.page))
  assert.equal(listed.page.work.work_id, work.work_id)
  assert(!('task_id' in listed.page.work), 'the work entry names work_id, never task_id')
  const old = await call('chariox.events.subscriptions', { task_id: work.work_id, origin_prompt_id: work.prompt_id })
  assert.match(old.error ?? '', /`work_id`/, 'the old task_id argument is refused and names work_id')
  console.log('W2 PASS: agent tools take work_id and answer agent_work, next_work_cursor, work and other_work, each entry named work_id; task_id is refused.')

  const armed = await call('chariox.events.timer', { ...turn, label: 'work vocabulary timer', delay_ms: 1000 })
  assert(!armed.error, armed.error)
  const wake = await until(async () => {
    const snapshot = (await rpc({ GetSessionState: { session_id: room } })).SessionState
    return (snapshot.session.agent_wakes ?? []).find(w => w.label === 'work vocabulary timer')
  }, 'the timer in the Room snapshot')
  assert.equal(wake.work_id, work.work_id)
  assert.deepEqual(taskKeys(wake), [], 'a wake names its work work_id')
  let lastRead = null
  const fired = await until(async () => {
    const read = lastRead = await call('chariox.events.inbox', { ...turn, after: 0 })
    return read.page?.events.find(e => e.source.id === wake.id)
  }, 'the timer event in the inbox').catch(error => { throw Error(`${error.message}: ${JSON.stringify(lastRead).slice(0, 1500)}`) })
  assert.equal(fired.payload.work_id, work.work_id)
  assert.deepEqual(taskKeys(fired.payload), [], 'the timer event names its work work_id')
  shown.wake = wake
  shown.timer = fired
  console.log('W5 PASS: a wake in the Room snapshot and its timer event in the inbox name the work work_id, with no task key.')

  const context = { ...createDefaultShellContext({ workspace, worktree: workspace }), sessionId: room, attachmentId: attachment, agentId: agent.id }
  const revision = (await working())?.revision ?? work.revision
  const stopped = await shell(context, `stop work ${work.work_id} ${revision}`)
  assert.equal(stopped.ok, true, stopped.message)
  assert.equal(stopped.message, `cancelled work ${work.work_id}`)
  const listedWork = await shell(context, 'session work')
  assert.equal(listedWork.ok, true, listedWork.message)
  const page = JSON.parse(listedWork.message)
  assert(!('tasks' in page) && Array.isArray(page.work), `session work answers work, not tasks: ${listedWork.message}`)
  assert(page.work.some(w => w.work_id === work.work_id && w.state === 'cancelled'), listedWork.message)
  assert(page.work.every(w => !('task_id' in w)), 'session work entries name work_id, never task_id')
  assert.deepEqual(taskKeys(page), [], 'session work has no task key, its obligations included')
  const oldWords = await shell(context, 'session tasks')
  assert.equal(oldWords.ok, false)
  const oldStop = await shell(context, `stop task ${work.work_id} ${revision}`)
  assert.equal(oldStop.ok, false)
  console.log('W3 PASS: the shared shell stops work with `stop work` and lists it with `session work` (work, work_id); the task words are refused.')

  fixtureMcp = await launchFixture()
  await rpc(requests.submitPromptRequest(room, attachment, agent.id, 'Keep this second fixture turn open.', []))
  const next = await until(async () => { const w = await working(); return w && w.work_id !== work.work_id && w }, 'second working entry')
  const inbox = await call('chariox.events.inbox', { work_id: next.work_id, origin_prompt_id: next.prompt_id, after: 0 })
  assert(!inbox.error, inbox.error)
  const notice = inbox.page.events.find(e => e.kind === 'work_cancelled')
  assert(notice, `a work_cancelled notice reaches the agent: ${JSON.stringify(inbox.page.events.map(e => e.kind))}`)
  assert.equal(notice.payload.cancelled_work_id, work.work_id)
  assert(!inbox.page.events.some(e => e.kind === 'task_cancelled'))
  console.log('W4 PASS: the cancelled agent reads a work_cancelled notice naming cancelled_work_id.')

  // A sub-agent whose turn is stopped reports child_finished to the room agent.
  const spawned = Object.values(await rpc({ SpawnAgent: { session_id: room, provider: 'dev-stub', alias: 'vocab-child', model, effort: 'low', execution_mode: null, permission_level: 'yolo', worktree_id: null, kernel_ref: null, slice_ref: null, worktree_placement: null } }))[0]
  const child = spawned.agent?.id ?? spawned.agent_id
  assert(child, JSON.stringify(spawned).slice(0, 300))
  const tree = async () => (await rpc({ ListDescendants: { session_id: room, agent_id: agent.id } })).AgentTree?.tree?.nodes ?? []
  if (!(await tree()).some(node => node.agent_id === child)) await rpc({ SetAgentParent: { session_id: room, agent_id: child, parent_agent_id: agent.id } })
  await rpc(requests.submitPromptRequest(room, attachment, child, 'Keep this turn open.', []))
  await until(async () => (await tree()).some(node => node.agent_id === child && ['running', 'starting'].includes(node.state)), 'the sub-agent in a turn', 60_000)
  await rpc({ CancelActivePrompt: { session_id: room, attachment_id: attachment, target_agent_id: child } })
  const childTurn = { work_id: next.work_id, origin_prompt_id: next.prompt_id }
  const finishedChild = await until(async () => {
    const read = await call('chariox.events.inbox', { ...childTurn, after: 0 })
    return read.page?.events.find(e => e.kind === 'child_finished' && e.payload.child_agent_id === child)
  }, 'child_finished in the room agent inbox', 60_000)
  assert.equal(typeof finishedChild.payload.child_work_id, 'string')
  assert.deepEqual(taskKeys(finishedChild.payload), [], 'child_finished names the work child_work_id, never a task key')
  shown.child = finishedChild
  console.log('W6 PASS: the room agent reads child_finished with child_work_id and no task key.')

  // The room agent's turn completes: its finished work reads completed, never done, and so does its Room notice.
  await rpc({ FocusAgent: { session_id: room, agent_id: agent.id } })
  await rpc({ CompletePrompt: { session_id: room } })
  const completed = await until(async () => {
    const snapshot = (await rpc({ GetSessionState: { session_id: room } })).SessionState
    return (snapshot.session.agent_work ?? []).find(w => w.work_id === next.work_id && w.state !== 'working')
  }, 'the finished work in the Room snapshot')
  assert.equal(completed.state, 'completed', JSON.stringify(completed))
  const finishedWork = await shell(context, 'session work')
  const finishedPage = JSON.parse(finishedWork.message)
  assert.equal(finishedPage.work.find(w => w.work_id === next.work_id)?.state, 'completed', finishedWork.message)
  assert.doesNotMatch(finishedWork.message, /"done"/, 'session work never says done')
  let outline = null
  const roomNotice = await until(async () => {
    outline = await rpc(requests.getSessionHistoryOutlineRequest(room, [agent.id], 8, null, true))
    const text = JSON.stringify(outline)
    return text.includes(': completed.') && text
  }, 'the Room notice that the work completed').catch(error => { throw Error(`${error.message}: ${JSON.stringify(outline).slice(-1500)}`) })
  assert.doesNotMatch(roomNotice, /: Done\./, 'the Room notice never says Done')
  shown.completed = { work: completed, notice: roomNotice.match(/[^"]*: completed\./)?.[0] }
  console.log('W7 PASS: finished work reads completed in the Room snapshot and session work, and the Room notice says completed, never done.')
  if (evidence) {
    await mkdir(evidence, { recursive: true })
    await writeFile(join(evidence, 'cli-session-work-stop-work.txt'), transcript.join('\n'))
    await writeFile(join(evidence, '05-no-task-words.txt'), [
      'Row 816: what a person or an agent reads of work, from a real built kernel (scripts/drills/work-vocabulary.mjs). No key says task.',
      '', '1) Room snapshot (GetSessionState session.agent_work, the agent\'s working entry):', JSON.stringify(shown.room, null, 1),
      '', '2) A wake (Room snapshot session.agent_wakes, the timer the agent armed with chariox.events.timer):', JSON.stringify(shown.wake, null, 1),
      '', '3) Its inbox event as the agent reads it (chariox.events.inbox):', JSON.stringify(shown.timer, null, 1),
      '', '4) child_finished in the room agent\'s inbox after its sub-agent was stopped (chariox.events.inbox):', JSON.stringify(shown.child, null, 1),
      '', '5) Session work (shared shell):', transcript.join('\n'),
      '', '6) Finished work (Room snapshot) and its Room notice:', JSON.stringify(shown.completed, null, 1),
    ].join('\n') + '\n')
  }
} finally {
  try {
    await client.close()
  } finally {
    if (kernel.pid > 1 && kernel.exitCode === null && kernel.signalCode === null) {
      kernel.kill('SIGTERM')
      await Promise.race([finished, delay(5_000)])
      if (kernel.exitCode === null && kernel.signalCode === null) kernel.kill('SIGKILL')
    }
    await finished
    await log.close()
    await rm(root, { recursive: true, force: true })
  }
}
