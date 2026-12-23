import { createECDH } from "node:crypto"
import { RelayClientIdentity } from "@chariox/kernel-client/ipc"

/** A relay identity with a new random key. OpenSSL drops a key's leading zero bytes; an identity takes all 32. */
export function createTestRelayIdentity(): RelayClientIdentity {
  const ecdh = createECDH("prime256v1")
  ecdh.generateKeys()
  const scalar = ecdh.getPrivateKey()
  return new RelayClientIdentity(Buffer.concat([Buffer.alloc(32 - scalar.length), scalar]))
}
