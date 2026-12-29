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
const stopAllowedPath = join(hookRoot, "stop-allowed");
const continuationPausedPath = join(hookRoot, "continuation-paused");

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
        steers.push(parsed);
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

function buildInjectSteps(steers) {
  const steps = [];
  for (const steer of steers) {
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

function formatStopReason(steers) {
  const parts = [];
  for (const steer of steers) {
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

const input = readInput();
const eventName =
  typeof input.hookEventName === "string" ? input.hookEventName : "";

if (eventName === "PreInvocation") {
  clearStopAllowed();
  clearContinuationPaused();
  const steps = buildInjectSteps(claimPendingSteers());
  emit(steps.length > 0 ? { injectSteps: steps } : {});
} else if (eventName === "PostInvocation") {
  clearStopAllowed();
  clearContinuationPaused();
  const steps = buildInjectSteps(claimPendingSteers());
  emit(
    steps.length > 0
      ? { injectSteps: steps, terminationBehavior: "force_continue" }
      : {},
  );
} else if (eventName === "Stop") {
  const canContinue = input.terminationReason === "NO_TOOL_CALL";
  // Antigravity fires Stop with fullyIdle=false (or continuationActive=true)
  // when pausing mid-turn for background tasks/timers/subagents within the same
  // session/prompt turn; only a final idle Stop should raise stop-allowed.
  const isFinalStop =
    input.fullyIdle !== false && input.continuationActive !== true;
  if (canContinue) {
    const reason = formatStopReason(claimPendingSteers());
    if (reason.length > 0) {
      clearStopAllowed();
      clearContinuationPaused();
      emit({ decision: "continue", reason });
      process.exit(0);
    }
  }

  if (!isFinalStop) {
    clearStopAllowed();
    // Publish continuation-paused before a final pending re-check so the kernel
    // knows model generation ended and only an internal background task/timer
    // keeps session/prompt open.
    try {
      writeFileSync(continuationPausedPath, "1");
    } catch {
      // Hook directory was removed during shutdown.
    }
    if (canContinue) {
      const lateReason = formatStopReason(claimPendingSteers());
      if (lateReason.length > 0) {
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
    const lateReason = formatStopReason(claimPendingSteers());
    if (lateReason.length > 0) {
      clearStopAllowed();
      emit({ decision: "continue", reason: lateReason });
      process.exit(0);
    }
  }

  emit({ decision: "allow" });
} else {
  emit({});
}
