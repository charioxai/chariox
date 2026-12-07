import { startRustBin } from "./start-rust-bin.mjs"

// The kernel starts provider processes only inside a cgroup of its own (Linux).
await startRustBin("chariox-kernel", { delegated: true })
