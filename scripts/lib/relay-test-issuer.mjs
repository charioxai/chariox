// SPDX-License-Identifier: AGPL-3.0-only
// Isolated drills use an ephemeral account issuer. Only its public settings
// go into the relay process. No production service or key store is involved.
import { createHash, createPublicKey, generateKeyPairSync, sign } from "node:crypto"

const encode = value => Buffer.from(JSON.stringify(value)).toString("base64url")

export function relayTestIssuer({
  privateKey = generateKeyPairSync("ed25519").privateKey,
  audience = "wss://relay.example.test/ws",
  realms = "*",
} = {}) {
  const publicKey = createPublicKey(privateKey)
  if (publicKey.asymmetricKeyType !== "ed25519") throw new Error("Expected an Ed25519 test key")
  const { x } = publicKey.export({ format: "jwk" })
  const kid = createHash("sha256").update(Buffer.from(x, "base64url")).digest("hex").slice(0, 16)
  const header = encode({ alg: "EdDSA", typ: "JWT", kid })
  const aud = new URL(audience).href
  return {
    env: {
      CHARIOX_RELAY_ISSUER_PUBLIC_KEYS: x,
      CHARIOX_RELAY_PUBLIC_URL: aud,
      CHARIOX_RELAY_ALLOWED_REALMS: realms,
    },
    issue({ issuer, subject, issued_at_ms, expires_at_ms, token_id, allowed_actions, ...scope }) {
      return this.sign({
        ...scope, iss: issuer, sub: subject, jti: token_id,
        iat: Math.floor(issued_at_ms / 1000), exp: Math.ceil(expires_at_ms / 1000),
        allowed_actions: allowed_actions.map(action => action.replaceAll("_", ".")),
      })
    },
    sign(claims) {
      const input = `${header}.${encode({ ...claims, aud })}`
      return `${input}.${sign(null, Buffer.from(input), privateKey).toString("base64url")}`
    },
  }
}
