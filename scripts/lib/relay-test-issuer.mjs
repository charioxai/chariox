// SPDX-License-Identifier: AGPL-3.0-only
// Isolated drills use an ephemeral account issuer. Only its public settings
// go into the relay process. No production service or key store is involved.
// A token names its relay, and a kernel signed in through the owner's Cloud dials
// that name. So a check names the relay it started, here or later with useRelay().
import { createHash, createPublicKey, generateKeyPairSync, sign } from "node:crypto"

const encode = value => Buffer.from(JSON.stringify(value)).toString("base64url")

export function relayTestIssuer({
  privateKey = generateKeyPairSync("ed25519").privateKey,
  audience,
  realms = "*",
} = {}) {
  const publicKey = createPublicKey(privateKey)
  if (publicKey.asymmetricKeyType !== "ed25519") throw new Error("Expected an Ed25519 test key")
  const { x } = publicKey.export({ format: "jwk" })
  const kid = createHash("sha256").update(Buffer.from(x, "base64url")).digest("hex").slice(0, 16)
  const header = encode({ alg: "EdDSA", typ: "JWT", kid })
  let relay = audience && new URL(audience).href
  const aud = () => {
    if (!relay) throw new Error("This check has not named its relay. Call useRelay() with the address of the relay it starts, for example ws://127.0.0.1:8123.")
    return relay
  }
  return {
    useRelay(url) { relay = new URL(url).href },
    get env() {
      return {
        CHARIOX_RELAY_ISSUER_PUBLIC_KEYS: x,
        CHARIOX_RELAY_PUBLIC_URL: aud(),
        CHARIOX_RELAY_ALLOWED_REALMS: realms,
      }
    },
    issue({ issuer, subject, issued_at_ms, expires_at_ms, token_id, allowed_actions, ...scope }) {
      return this.sign({
        ...scope, iss: issuer, sub: subject, jti: token_id,
        iat: Math.floor(issued_at_ms / 1000), exp: Math.ceil(expires_at_ms / 1000),
        allowed_actions: allowed_actions.map(action => action.replaceAll("_", ".")),
      })
    },
    sign(claims) {
      const input = `${header}.${encode({ ...claims, aud: aud() })}`
      return `${input}.${sign(null, Buffer.from(input), privateKey).toString("base64url")}`
    },
  }
}
