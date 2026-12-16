#!/usr/bin/env node
import { hasSignedCatalog } from "./catalog.js";
import { startStoreServer } from "./server.js";

function parseArgs(argv: string[]): Record<string, string> {
  const out: Record<string, string> = {};
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (!arg || !arg.startsWith("--")) continue;
    const next = argv[i + 1];
    if (next && !next.startsWith("--")) {
      out[arg.slice(2)] = next;
      i += 1;
    }
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const dataDir = args["data-dir"] ?? process.env.CHARIOX_STORE_DATA_DIR ?? "";
const host = args.host ?? process.env.CHARIOX_STORE_HOST ?? "127.0.0.1";
const port = Number(args.port ?? process.env.CHARIOX_STORE_PORT ?? "8790");

if (!dataDir) {
  console.error("error: --data-dir or CHARIOX_STORE_DATA_DIR is required");
  process.exit(2);
}
if (!hasSignedCatalog(dataDir)) {
  console.error(`error: ${dataDir} does not contain signed v1/catalog.json and v1/catalog.sig`);
  process.exit(2);
}

const started = await startStoreServer({ dataDir, host, port });
console.log(`chariox-store listening on ${started.url} (data: ${dataDir})`);

for (const signal of ["SIGINT", "SIGTERM"] as const) {
  process.on(signal, () => {
    void started.close().then(() => process.exit(0));
  });
}
