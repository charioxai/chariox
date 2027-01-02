import { productionSource } from '../lib/rust-production-source.mjs'

const write = /(?:\.\s*append_event(?:_detached)?|RoomRecord::new)\s*\(\s*"(session\.(?:created|updated|ended|deleted)|workflow\.publication\.(?:materialized|reconfigured))"/g

export default {
  name: 'room-writes',
  rule: 'A whole Room is saved under its own write lock',
  rootFix: 'pass the Room ID and the change to SessionStateStore::change_room',
  ratchet: 'none',
  scan(ctx) {
    const findings = []
    for (const file of ctx.files) {
      if (!file.startsWith('apps/kernel/') || !file.endsWith('.rs') || file === 'apps/kernel/base/src/session/room_write.rs') continue
      const source = ctx.read(file)
      if (!source || (!source.includes('append_event') && !source.includes('RoomRecord::new'))) continue
      let code
      for (const hit of source.matchAll(write)) {
        code ??= productionSource(source, file)
        if (code[hit.index] === hit[0][0]) findings.push({ file, line: code.slice(0, hit.index).split('\n').length, what: 'direct write of ' + hit[1] })
      }
    }
    return findings
  },
}
