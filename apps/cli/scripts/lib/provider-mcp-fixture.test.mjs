import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import path from 'node:path'
import test from 'node:test'
import { setTimeout as sleep } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { bindProviderMcpFixture, PROVIDER_MCP_FIXTURE_MODEL } from './provider-mcp-fixture.mjs'

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../../..')
const fixtureSource = [
  readFileSync(
    path.join(repoRoot, 'apps/kernel/src/provider/registry/dev_stub_adapter/runtime_mcp_client.cjs'),
    'utf8',
  ),
  readFileSync(
    path.join(repoRoot, 'apps/kernel/src/provider/registry/dev_stub_adapter/runtime_mcp_fixture.cjs'),
    'utf8',
  ),
].join('\n')

const requests = {
  sendTerminalInputRequest(sessionId, attachmentId, input, providerRunId) {
    return { kind: 'input', sessionId, attachmentId, input, providerRunId }
  },
  pumpTerminalOutputRequest(sessionId, attachmentId) {
    return { kind: 'pump', sessionId, attachmentId }
  },
}

async function startMockMcpServer(handler) {
  const server = createServer(async (req, res) => {
    let body = ''
    for await (const chunk of req) body += chunk
    const rpc = JSON.parse(body)
    try {
      const result = await handler({
        url: req.url,
        auth: req.headers.authorization,
        rpc,
      })
      res.writeHead(200, { 'content-type': 'application/json' })
      res.end(JSON.stringify({ jsonrpc: '2.0', id: rpc.id, result }))
    } catch (error) {
      res.writeHead(500, { 'content-type': 'application/json' })
      res.end(JSON.stringify({ jsonrpc: '2.0', id: rpc.id, error: { message: error.message } }))
    }
  })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  const { port } = server.address()
  return {
    url: `http://127.0.0.1:${port}/mcp`,
    close: () => new Promise(resolve => server.close(resolve)),
  }
}

function startFixtureHarness({ url, token, bootDelayMs = 0, outOfOrderChunks = false }) {
  const runId = 'run-row164'
  const listeners = new Set()
  const pumpQueue = []
  let nextRecordId = 1
  let child = null
  let closed = false
  let pendingSwap = null

  const emitRecord = bytes => {
    const recordId = nextRecordId++
    const asBytes = recordId % 2 === 0 ? Uint8Array.from(bytes) : Array.from(bytes)
    const record = { record_id: recordId, provider_run_id: runId, kind: 'Output', bytes: asBytes }
    if (outOfOrderChunks) {
      if (!pendingSwap) {
        pendingSwap = record
        return
      }
      // Deliver the later record via live event first and queue the earlier one for pump.
      const earlier = pendingSwap
      pendingSwap = null
      for (const listener of listeners) listener({ event: 'terminal_output', records: [record] })
      pumpQueue.push(earlier)
      return
    }
    pumpQueue.push(record)
    for (const listener of listeners) listener({ event: 'terminal_output', records: [record] })
  }

  const launchChild = () => {
    if (closed) return
    child = spawn(process.execPath, ['-e', fixtureSource], {
      env: {
        ...process.env,
        CHARIOX_DEV_STUB_RUNTIME_MCP_URL: url,
        CHARIOX_DEV_STUB_RUNTIME_MCP_TOKEN: token,
      },
      stdio: ['pipe', 'pipe', 'pipe'],
    })
    child.stdout.on('data', chunk => {
      const step = outOfOrderChunks ? 2048 : chunk.length
      for (let i = 0; i < chunk.length; i += step) {
        emitRecord(chunk.subarray(i, i + step))
      }
      if (outOfOrderChunks && pendingSwap) {
        const tail = pendingSwap
        pendingSwap = null
        pumpQueue.push(tail)
      }
    })
  }

  if (bootDelayMs > 0) {
    setTimeout(launchChild, bootDelayMs)
  } else {
    launchChild()
  }

  const client = {
    onKernelEvent(cb) {
      listeners.add(cb)
      return () => listeners.delete(cb)
    },
    async subscribeToKernelEvents() {},
    async send(req) {
      if (req.kind === 'input') {
        // Before the fixture process boots, early terminal input is dropped.
        if (child && !child.killed && child.stdin.writable) {
          child.stdin.write(req.input)
        }
        return { TerminalInputSent: {} }
      }
      if (req.kind === 'pump') {
        const records = pumpQueue.splice(0, pumpQueue.length)
        return { TerminalOutput: { records } }
      }
      throw Error(`unexpected request ${JSON.stringify(req)}`)
    },
  }

  const run = bindProviderMcpFixture(
    { id: runId, provider: 'dev-stub', model: PROVIDER_MCP_FIXTURE_MODEL },
    { client, requests, sessionId: 'session-row164', attachmentId: 'att-row164' },
  )

  return {
    fixture: run.fixtureMcp,
    client,
    async close() {
      closed = true
      if (child && child.exitCode === null) {
        child.kill('SIGTERM')
        await Promise.race([
          new Promise(resolve => child.once('exit', resolve)),
          sleep(1000),
        ])
        if (child.exitCode === null) child.kill('SIGKILL')
      }
    },
  }
}

test('waits for fixture startup before sending the first authenticated discovery call', async () => {
  const token = 'row164-boot-token-secret'
  const server = await startMockMcpServer(({ auth, rpc }) => {
    assert.equal(auth, `Bearer ${token}`)
    assert.equal(rpc.method, 'tools/list')
    return { tools: [{ name: 'chariox.events.timer' }] }
  })
  const harness = startFixtureHarness({ url: server.url, token, bootDelayMs: 250 })
  try {
    const result = await harness.fixture.call('tools/list', {}, { timeoutMs: 2500 })
    assert.deepEqual(result, { tools: [{ name: 'chariox.events.timer' }] })
  } finally {
    await harness.close()
    await server.close()
  }
})

test('reassembles large out-of-order chunked tools/list output by record_id', async () => {
  const token = 'row164-large-token-secret'
  const tools = Array.from({ length: 150 }, (_, index) => ({
    name: `chariox.tool.${index}`,
    description: `Authenticated discovery tool ${index}: ${'x'.repeat(1000)}`,
  }))
  const server = await startMockMcpServer(({ auth, rpc }) => {
    assert.equal(auth, `Bearer ${token}`)
    assert.equal(rpc.method, 'tools/list')
    return { tools }
  })
  const harness = startFixtureHarness({ url: server.url, token, outOfOrderChunks: true })
  try {
    const result = await harness.fixture.call('tools/list', {}, { timeoutMs: 5000 })
    assert.equal(result.tools.length, 150)
    assert.equal(result.tools[0].name, 'chariox.tool.0')
    assert.equal(result.tools[149].name, 'chariox.tool.149')
  } finally {
    await harness.close()
    await server.close()
  }
})

test('concurrent slow timer call does not block authenticated initialize or tools/list discovery', async () => {
  const token = 'row164-concurrent-token-secret'
  let timerStartedResolve
  const timerStarted = new Promise(resolve => {
    timerStartedResolve = resolve
  })
  const server = await startMockMcpServer(async ({ auth, rpc }) => {
    assert.equal(auth, `Bearer ${token}`)
    if (rpc.method === 'tools/call' && rpc.params?.name === 'chariox.events.timer') {
      timerStartedResolve()
      await sleep(1200)
      return { content: [{ type: 'text', text: 'timer-ok' }], structuredContent: { ok: true } }
    }
    if (rpc.method === 'initialize') {
      return { protocolVersion: '2025-03-26', serverInfo: { name: 'chariox-runtime' } }
    }
    if (rpc.method === 'tools/list') {
      return { tools: [{ name: 'chariox.events.timer' }] }
    }
    throw Error(`unexpected method ${rpc.method}`)
  })
  const harness = startFixtureHarness({ url: server.url, token })
  let timerPromise
  try {
    timerPromise = harness.fixture.call(
      'tools/call',
      { name: 'chariox.events.timer', arguments: { delay_seconds: 1 } },
      { timeoutMs: 5000 },
    )
    timerPromise.catch(() => {})
    await timerStarted
    const [initResult, listResult] = await Promise.all([
      harness.fixture.call('initialize', {}, { timeoutMs: 800 }),
      harness.fixture.call('tools/list', {}, { timeoutMs: 800 }),
    ])
    assert.equal(initResult.protocolVersion, '2025-03-26')
    assert.deepEqual(listResult, { tools: [{ name: 'chariox.events.timer' }] })
    const timerResult = await timerPromise
    assert.equal(timerResult.structuredContent.ok, true)
  } finally {
    await harness.close()
    await server.close()
  }
})

test('MP11_MCP_PING readiness check succeeds after READY is consumed and does not overwrite lastInputDigest', async () => {
  const token = 'row164-digest-token-secret'
  const server = await startMockMcpServer(() => ({ ok: true }))
  const harness = startFixtureHarness({ url: server.url, token })
  try {
    // Drain MP11_MCP_FIXTURE_READY before the first fixture call so readiness must use PING/PONG.
    let sawReady = false
    for (let attempt = 0; attempt < 40 && !sawReady; attempt++) {
      const pumped = await harness.client.send(requests.pumpTerminalOutputRequest('session-row164', 'att-row164'))
      const text = (pumped.TerminalOutput?.records ?? [])
        .map(record => Buffer.from(record.bytes).toString('utf8'))
        .join('')
      if (text.includes('MP11_MCP_FIXTURE_READY')) sawReady = true
      else await sleep(25)
    }
    assert.equal(sawReady, true)
    const before = await harness.fixture.call('fixture/input-digest', {}, { timeoutMs: 3000 })
    assert.equal(before.sha256, null)
  } finally {
    await harness.close()
    await server.close()
  }
})

test('redacts every encoding of runtimeToken and routes proxy calls', async () => {
  const token = 'row164+secret/token=value'
  const seenUrls = []
  const server = await startMockMcpServer(({ url, auth }) => {
    assert.equal(auth, `Bearer ${token}`)
    seenUrls.push(url)
    return {
      leaked: [
        token,
        encodeURIComponent(token),
        Buffer.from(token).toString('base64'),
        Buffer.from(token).toString('base64url'),
      ],
    }
  })
  const harness = startFixtureHarness({ url: server.url, token })
  try {
    const result = await harness.fixture.proxy('ext-1').call('tools/list', {}, { timeoutMs: 3000 })
    assert.deepEqual(seenUrls, ['/mcp/proxy/ext-1'])
    assert.deepEqual(result.leaked, ['[REDACTED]', '[REDACTED]', '[REDACTED]', '[REDACTED]'])
  } finally {
    await harness.close()
    await server.close()
  }
})
