// MP-11 #879: private dev-stub tool execution through the existing kernel terminal path.
import { randomUUID } from 'node:crypto'
import { setTimeout as sleep } from 'node:timers/promises'
export const PROVIDER_MCP_FIXTURE_MODEL = 'runtime-mcp-fixture'

export function bindProviderMcpFixture(run, { client, requests, sessionId, attachmentId }) {
  if (run.model !== PROVIDER_MCP_FIXTURE_MODEL || run.provider !== 'dev-stub') {
    throw new Error('MCP drill requires the explicit private dev-stub fixture')
  }
  const fixture = new ProviderMcpFixture({
    client,
    requests,
    sessionId,
    attachmentId,
    runId: run.id,
    ready: false,
  })
  return Object.defineProperty({ ...run }, 'fixtureMcp', { value: fixture })
}

function decodeRecordText(record) {
  if (Array.isArray(record.bytes)) return Buffer.from(record.bytes).toString('utf8')
  if (ArrayBuffer.isView(record.bytes)) {
    return Buffer.from(record.bytes.buffer, record.bytes.byteOffset, record.bytes.byteLength).toString('utf8')
  }
  return String(record.text ?? '')
}

class OutputAccumulator {
  #runId
  #indexed = new Map()
  #unindexed = []
  #length = 0
  #dirty = false
  #cached = ''
  constructor(runId) { this.#runId = runId }
  receive(records) {
    for (const record of records ?? []) {
      if (record.provider_run_id !== this.#runId || record.kind === 'PromptEcho') continue
      if (record.record_id !== undefined) {
        if (this.#indexed.has(record.record_id)) continue
        const chunk = decodeRecordText(record)
        this.#length += chunk.length
        if (this.#length > 16 * 1024 * 1024) throw Error('private fixture output exceeded limit')
        this.#indexed.set(record.record_id, chunk)
        this.#dirty = true
      } else {
        const chunk = decodeRecordText(record)
        this.#length += chunk.length
        if (this.#length > 16 * 1024 * 1024) throw Error('private fixture output exceeded limit')
        this.#unindexed.push(chunk)
        this.#dirty = true
      }
    }
  }
  text() {
    if (!this.#dirty) return this.#cached
    const parts = []
    if (this.#indexed.size > 0) {
      const ids = Array.from(this.#indexed.keys()).sort((a, b) => Number(a) - Number(b))
      for (const id of ids) parts.push(this.#indexed.get(id))
    }
    for (const chunk of this.#unindexed) parts.push(chunk)
    this.#cached = parts.join('')
    this.#dirty = false
    return this.#cached
  }
}

class ProviderMcpFixture {
  #context
  #proxy
  constructor(context, proxy = null) { this.#context = context; this.#proxy = proxy }
  proxy(name) { return new ProviderMcpFixture(this.#context, name) }
  toJSON() { return { kind: 'private-provider-mcp-fixture' } }
  async call(method, params = {}, { timeoutMs = 95000, pollMs = 25, rawEnvelope = false } = {}) {
    const { client, requests, sessionId, attachmentId, runId } = this.#context
    const id = randomUUID()
    const output = new OutputAccumulator(runId)
    let outputError = null
    const deadline = Date.now() + timeoutMs
    const bounded = async promise => {
      let timer
      try {
        return await Promise.race([Promise.resolve(promise), new Promise((_, reject) => {
          timer = setTimeout(() => reject(Error('private provider MCP fixture timed out')), Math.max(1, deadline - Date.now()))
        })])
      } finally { clearTimeout(timer) }
    }
    const unsubscribe = client.onKernelEvent?.(event => {
      try { if (event.event === 'terminal_output') output.receive(event.records) } catch (error) { outputError = error }
    })
    const pump = async () => {
      const response = await bounded(client.send(requests.pumpTerminalOutputRequest(sessionId, attachmentId)))
      if (outputError) throw outputError
      output.receive((response.TerminalOutput ?? response.TerminalOutputPumped)?.records)
    }
    try {
      // Subscribe before input so another observer's pump cannot consume the result.
      await bounded(client.subscribeToKernelEvents?.(sessionId, attachmentId))
      if (!this.#context.ready) {
        const pingId = randomUUID()
        const pongRe = new RegExp(`(?:MP11_MCP_FIXTURE_READY|MP11_MCP_PONG ${pingId})[\\r\\n]`)
        let lastPing = 0
        while (Date.now() < deadline) {
          if (outputError) throw outputError
          if (pongRe.test(output.text())) {
            this.#context.ready = true
            break
          }
          const now = Date.now()
          if (now - lastPing >= 150) {
            lastPing = now
            await bounded(client.send(requests.sendTerminalInputRequest(sessionId, attachmentId, `\nMP11_MCP_PING ${pingId}\n`, runId)))
          }
          await pump()
          if (pongRe.test(output.text())) {
            this.#context.ready = true
            break
          }
          await sleep(pollMs)
        }
        if (!this.#context.ready) throw Error('private provider MCP fixture timed out')
      }
      const payload = { method, params, proxy: this.#proxy, timeoutMs }
      const input = `\nMP11_MCP_REQUEST ${id} ${Buffer.from(JSON.stringify(payload)).toString('base64')}\n`
      if (input.length > 1024 * 1024) throw Error('private fixture request exceeded limit')
      await bounded(client.send(requests.sendTerminalInputRequest(sessionId, attachmentId, input, runId)))
      const resultRe = new RegExp(`MP11_MCP_RESULT ${id} ([A-Za-z0-9+/=]+)[\\r\\n]`)
      while (Date.now() < deadline) {
        if (outputError) throw outputError
        let match = output.text().match(resultRe)
        if (!match) {
          await pump()
          match = output.text().match(resultRe)
        }
        if (match) {
          const envelope = JSON.parse(Buffer.from(match[1], 'base64').toString('utf8'))
          if (rawEnvelope) return envelope
          if (envelope.error) throw Error(`runtime MCP ${method} failed: ${JSON.stringify(envelope.error)}`)
          return envelope.result
        }
        await sleep(pollMs)
      }
      throw Error('private provider MCP fixture timed out')
    } finally { unsubscribe?.() }
  }
}
