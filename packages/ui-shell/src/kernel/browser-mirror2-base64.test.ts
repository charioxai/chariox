// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { createDeflateRaw, constants as zlib } from 'node:zlib'
import { Mirror2Inflater } from './browser-mirror2.js'

async function deflateRawBase64(payload: Buffer): Promise<string> {
  const def = createDeflateRaw({ level: 1 })
  const chunks: Buffer[] = []
  def.on('data', chunk => chunks.push(chunk))
  await new Promise<void>((resolve, reject) => {
    def.once('error', reject)
    def.write(payload)
    def.flush(zlib.Z_SYNC_FLUSH, () => resolve())
  })
  def.close()
  return Buffer.concat(chunks).toString('base64')
}

test('Row 1449: Mirror2Inflater decodes base64 packets without per-byte Uint8Array.from callback overhead', async () => {
  const body = JSON.stringify({ document_id: 'd1', sequence: 1, payload: 'x'.repeat(200_000) })
  const raw = Buffer.from(body, 'utf8')
  const compressedB64 = await deflateRawBase64(raw)

  const inflater = new Mirror2Inflater()
  let uint8FromCalls = 0
  const origFrom = Uint8Array.from
  Uint8Array.from = function (this: unknown, ...args: Parameters<typeof Uint8Array.from>) {
    uint8FromCalls++
    return origFrom.apply(this, args as never)
  } as typeof Uint8Array.from

  try {
    const out = await inflater.inflate(compressedB64, raw.length)
    assert.equal(out, body)
    assert.equal(uint8FromCalls, 0, `expected 0 Uint8Array.from per-byte callback calls during inflate, got ${uint8FromCalls}`)
  } finally {
    Uint8Array.from = origFrom
    inflater.close()
  }
})
