import {
  readdirSync,
  readFileSync,
  renameSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const hookRoot =
  process.env.CHARIOX_ANTIGRAVITY_STEER_HOOK_DIR ||
  dirname(dirname(fileURLToPath(import.meta.url)));
const pendingDir = join(hookRoot, "pending");
const claimedDir = join(hookRoot, "claimed");
const takenDir = join(hookRoot, "taken");
const stopAllowedPath = join(hookRoot, "stop-allowed");
const continuationPausedPath = join(hookRoot, "continuation-paused");
const modelInFlightPath = join(hookRoot, "model-in-flight");
const yieldStopReadyPath = join(hookRoot, "yield-stop-ready");

function readInput() {
  try {
    const raw = readFileSync(0, "utf8").trim();
    return raw ? JSON.parse(raw) : {};
  } catch {
    return {};
  }
}

function claimPendingSteers() {
  let entries;
  try {
    entries = readdirSync(pendingDir)
      .filter((name) => name.endsWith(".json") && !name.startsWith("."))
      .sort();
  } catch {
    return [];
  }

  const steers = [];
  for (const name of entries) {
    const src = join(pendingDir, name);
    const claimed = join(
      claimedDir,
      `${name}.${process.pid}.${Math.random().toString(16).slice(2)}`,
    );
    try {
      renameSync(src, claimed);
    } catch {
      continue;
    }
    try {
      const parsed = JSON.parse(readFileSync(claimed, "utf8"));
      if (parsed && typeof parsed === "object") {
        steers.push({ name, steer: parsed });
      }
    } catch {
      // Ignore malformed steer payload after claiming so the loop never stalls.
    } finally {
      try {
        unlinkSync(claimed);
      } catch {
        // Claimed file was already removed.
      }
    }
  }
  return steers;
}

function recordTakenSteers(entries) {
  for (const entry of entries) {
    const promptId =
      typeof entry.steer.promptId === "string" ? entry.steer.promptId.trim() : "";
    if (!promptId) {
      continue;
    }
    const temp = join(
      takenDir,
      `.tmp-${entry.name}.${process.pid}.${Math.random().toString(16).slice(2)}`,
    );
    const dest = join(takenDir, entry.name);
    try {
      writeFileSync(temp, JSON.stringify({ promptId }));
      renameSync(temp, dest);
    } catch {
      try {
        unlinkSync(temp);
      } catch {
        // Ignore cleanup failure during shutdown.
      }
    }
  }
}

function buildInjectSteps(entries) {
  const steps = [];
  for (const { steer } of entries) {
    if (
      typeof steer.systemMessage === "string" &&
      steer.systemMessage.trim().length > 0
    ) {
      steps.push({
        systemMessage: {
          systemMessage: steer.systemMessage,
        },
      });
    }
    if (typeof steer.userMessage === "string" && steer.userMessage.length > 0) {
      steps.push({
        userMessage: steer.userMessage,
      });
    }
  }
  return steps;
}

function formatStopReason(entries) {
  const parts = [];
  for (const { steer } of entries) {
    const segments = [];
    if (
      typeof steer.systemMessage === "string" &&
      steer.systemMessage.trim().length > 0
    ) {
      segments.push(
        `<system_context>\n${steer.systemMessage.trim()}\n</system_context>`,
      );
    }
    if (typeof steer.userMessage === "string" && steer.userMessage.length > 0) {
      segments.push(steer.userMessage);
    }
    if (segments.length > 0) {
      parts.push(segments.join("\n\n"));
    }
  }
  return parts.join("\n\n");
}

function emit(payload) {
  process.stdout.write(`${JSON.stringify(payload)}\n`);
}

function clearStopAllowed() {
  try {
    unlinkSync(stopAllowedPath);
  } catch {
    // Fence file was not present or was already cleared.
  }
}

function clearContinuationPaused() {
  try {
    unlinkSync(continuationPausedPath);
  } catch {
    // Fence file was not present or was already cleared.
  }
}

function markModelInFlight() {
  try {
    writeFileSync(modelInFlightPath, "1");
  } catch {
    // Hook directory was removed during shutdown.
  }
}

function clearModelInFlight() {
  try {
    unlinkSync(modelInFlightPath);
  } catch {
    // Marker file was not present or was already cleared.
  }
}

function clearYieldStopReady() {
  try {
    unlinkSync(yieldStopReadyPath);
  } catch {
    // Marker file was not present or was already cleared.
  }
}

const input = readInput();
const eventName =
  typeof input.hookEventName === "string" ? input.hookEventName : "";

if (eventName === "PreInvocation") {
  markModelInFlight();
  clearStopAllowed();
  clearContinuationPaused();
  clearYieldStopReady();
  const claimed = claimPendingSteers();
  const steps = buildInjectSteps(claimed);
  if (steps.length > 0) {
    recordTakenSteers(claimed);
  }
  emit(steps.length > 0 ? { injectSteps: steps } : {});
} else if (eventName === "PostInvocation") {
  clearModelInFlight();
  clearStopAllowed();
  clearContinuationPaused();
  clearYieldStopReady();
  const claimed = claimPendingSteers();
  const steps = buildInjectSteps(claimed);
  if (steps.length > 0) {
    recordTakenSteers(claimed);
  }
  emit(
    steps.length > 0
      ? { injectSteps: steps, terminationBehavior: "force_continue" }
      : {},
  );
} else if (eventName === "Stop") {
  const hasTerminationReason = typeof input.terminationReason === "string";
  if (hasTerminationReason) {
    clearModelInFlight();
  }
  const canContinue = input.terminationReason === "NO_TOOL_CALL";
  // Antigravity fires Stop with fullyIdle=false (or continuationActive=true)
  // when pausing mid-turn for background tasks/timers/subagents within the same
  // session/prompt turn; only a final idle Stop should raise stop-allowed.
  const isFinalStop =
    input.fullyIdle !== false && input.continuationActive !== true;
  if (canContinue) {
    const claimed = claimPendingSteers();
    const reason = formatStopReason(claimed);
    if (reason.length > 0) {
      recordTakenSteers(claimed);
      clearStopAllowed();
      clearContinuationPaused();
      clearYieldStopReady();
      emit({ decision: "continue", reason });
      process.exit(0);
    }
  }

  if (!isFinalStop) {
    clearStopAllowed();
    clearYieldStopReady();
    // Publish continuation-paused before a final pending re-check so the kernel
    // knows model generation ended and only an internal background task/timer
    // keeps session/prompt open.
    try {
      writeFileSync(continuationPausedPath, "1");
    } catch {
      // Hook directory was removed during shutdown.
    }
    if (canContinue) {
      const lateClaimed = claimPendingSteers();
      const lateReason = formatStopReason(lateClaimed);
      if (lateReason.length > 0) {
        recordTakenSteers(lateClaimed);
        clearContinuationPaused();
        emit({ decision: "continue", reason: lateReason });
        process.exit(0);
      }
    }
    emit({ decision: "allow" });
    process.exit(0);
  }

  clearContinuationPaused();
  // Publish stop-allowed before a final pending re-check so a concurrent
  // kernel steer either gets claimed here or retracts itself into the queue.
  try {
    writeFileSync(stopAllowedPath, "1");
  } catch {
    // Hook directory was removed during shutdown.
  }

  if (canContinue) {
    const lateClaimed = claimPendingSteers();
    const lateReason = formatStopReason(lateClaimed);
    if (lateReason.length > 0) {
      recordTakenSteers(lateClaimed);
      clearStopAllowed();
      clearYieldStopReady();
      emit({ decision: "continue", reason: lateReason });
      process.exit(0);
    }
  }

  // Dedicated positive sign for yielded-turn settlement: written ONLY when
  // terminationReason was explicitly present on a final idle Stop, leaving
  // main's stop-allowed idle-settle behaviour intact when terminationReason is absent.
  if (hasTerminationReason) {
    try {
      writeFileSync(yieldStopReadyPath, "1");
    } catch {
      // Hook directory was removed during shutdown.
    }
  }

  emit({ decision: "allow" });
} else {
  emit({});
}
