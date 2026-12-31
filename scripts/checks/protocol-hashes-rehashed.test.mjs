// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './protocol-hashes-rehashed.mjs'

const TYPES = 'apps/kernel/base/src/local/api/types.rs'
const PEER = 'apps/kernel/base/src/transport/relay_peer.rs'
const PINS = 'fixtures/protocol-hash-pins.json'
const files = (local, peer, pins) => ({
  [TYPES]: `pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = ${local};\n`,
  [PEER]: `pub const RELAY_PEER_PROTOCOL_VERSION: u32 = ${peer};\n`,
  [PINS]: JSON.stringify(pins) + '\n',
})

test('pins that match the protocol pair pass', () => {
  const r = makeRepo(files(10, 5, { local: 10, relayPeer: 5 }))
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('a bump without the rehash is red and names the command', () => {
  const r = makeRepo(files(10, 5, { local: 10, relayPeer: 5 }))
  r.write(TYPES, files(11, 6, { local: 10, relayPeer: 5 })[TYPES])
  r.write(PEER, files(11, 6, { local: 10, relayPeer: 5 })[PEER])
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /protocol-hash-pins\.json:1: the protocol is 11\/6 but the snapshot hashes .* pinned for 10\/5; run pnpm protocol:rehash\. Root fix: run pnpm protocol:rehash/)
  r.dispose()
})

test('a bump of the relay peer alone is red too', () => {
  const r = makeRepo(files(10, 5, { local: 10, relayPeer: 5 }))
  r.write(PEER, files(10, 6, { local: 10, relayPeer: 5 })[PEER])
  assert.equal(r.run(check.name).status, 1)
  r.dispose()
})

test('the bump with the re-pinned file passes', () => {
  const r = makeRepo(files(10, 5, { local: 10, relayPeer: 5 }))
  for (const [path, text] of Object.entries(files(11, 6, { local: 11, relayPeer: 6 }))) r.write(path, text)
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})

test('a missing pins file is red', () => {
  const r = makeRepo({ [TYPES]: files(10, 5, {})[TYPES], [PEER]: files(10, 5, {})[PEER] })
  const result = r.run(check.name)
  assert.equal(result.status, 1)
  assert.match(result.text, /run pnpm protocol:rehash/)
  r.dispose()
})

test('row 2025: an unnamed protocol_shapes test file is refused, including commented-out mod lines', () => {
  const shapesDir = 'apps/kernel/src/local/api/tests/protocol_shapes'
  const r = makeRepo({
    ...files(10, 5, { local: 10, relayPeer: 5 }),
    [`${shapesDir}/mod.rs`]: '// mod orphan;\nmod wired;\n',
    [`${shapesDir}/wired.rs`]: '#[test] fn wired() {}\n',
    [`${shapesDir}/orphan.rs`]: '#[test] fn orphan() {}\n',
  })
  const bad = r.run(check.name)
  assert.equal(bad.status, 1)
  assert.match(bad.text, /protocol_shapes\/orphan\.rs:1: protocol shape test file is not declared/)
  assert.doesNotMatch(bad.text, /protocol_shapes\/wired\.rs/)

  r.write(`${shapesDir}/mod.rs`, 'mod orphan;\nmod wired;\n')
  assert.equal(r.run(check.name).status, 0)

  r.write(`${shapesDir}/mod.rs`, '#[path = "orphan.rs"]\nmod aliased;\nmod wired;\n')
  assert.equal(r.run(check.name).status, 0)

  r.write(`${shapesDir}/mod.rs`, '#[path = "wired.rs"]\nmod orphan;\n')
  const redirected = r.run(check.name)
  assert.equal(redirected.status, 1)
  assert.match(redirected.text, /protocol_shapes\/orphan\.rs:1: protocol shape test file is not declared/)
  r.dispose()
})

test('row 2622: a stale or missing client-wire manifest is red and names both numbers and the renewal command', () => {
  const manifest = 'apps/kernel/tests/client-wire/manifest.json'
  const r = makeRepo({
    ...files(1124, 486, { local: 1124, relayPeer: 486 }),
    'apps/kernel/tests/client_wire.rs': '// test\n',
    [manifest]: JSON.stringify({ local_protocol: 1117 }) + '\n',
  })
  const stale = r.run(check.name)
  assert.equal(stale.status, 1)
  assert.match(
    stale.text,
    /apps\/kernel\/tests\/client-wire\/manifest\.json:1: apps\/kernel\/tests\/client-wire\/manifest\.json records local_protocol 1117, but the code is at 1124; renew it with: CHARIOX_UPDATE_CLIENT_WIRE=1 cargo test --locked -p chariox-kernel --test client_wire/,
  )

  r.write(manifest, JSON.stringify({ local_protocol: 1124 }) + '\n')
  assert.equal(r.run(check.name).status, 0)
  r.dispose()
})
