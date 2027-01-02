#!/usr/bin/env node
// Runs an App contracts CI command while streaming output live, and appends failing
// test names or compiler diagnostics to $GITHUB_STEP_SUMMARY on non-zero exit.
import { spawn } from 'node:child_process';
import { appendFileSync, realpathSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const MAX_SUMMARY_ITEMS = 25;
const ANSI_ESCAPE = /\x1B\[[0-9;]*[A-Za-z]/g;

export function stripAnsi(text) {
  return text.replace(ANSI_ESCAPE, '');
}

function dedupe(items) {
  const seen = new Set();
  const out = [];
  for (const item of items) {
    const trimmed = item.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

export function extractFailures(kind, rawOutput) {
  const output = stripAnsi(rawOutput).replace(/\r\n/g, '\n');
  if (kind === 'cargo') {
    const tests = [];
    for (const match of output.matchAll(/^test\s+(.+?)\s+\.\.\.\s+FAILED\s*$/gm)) {
      tests.push(match[1]);
    }
    const lines = output.split('\n');
    for (let i = 0; i < lines.length; i += 1) {
      if (lines[i].trim() !== 'failures:') continue;
      const block = [];
      let j = i + 1;
      for (; j < lines.length; j += 1) {
        const line = lines[j];
        if (!line.trim()) break;
        if (/^ {4}\S/.test(line)) block.push(line.trim());
        else {
          block.length = 0;
          break;
        }
      }
      if (block.length > 0) tests.push(...block);
    }
    const uniqueTests = dedupe(tests);
    if (uniqueTests.length > 0) return uniqueTests;
    return dedupe(output.split('\n').filter(line => /^error(?:\[E\d+\])?:/.test(line.trim())));
  }

  if (kind === 'node-test') {
    const tests = [];
    for (const line of output.split('\n')) {
      const spec = line.match(/^\s*[✖×]\s+(.+?)(?:\s+\(\d+(?:\.\d+)?m?s\))?\s*$/);
      if (spec) {
        const name = spec[1].trim();
        if (name !== 'failing tests:') tests.push(name);
        continue;
      }
      const tap = line.match(/^\s*not ok \d+\s+-\s+(.+?)\s*$/);
      if (tap) tests.push(tap[1].trim());
    }
    const uniqueTests = dedupe(tests);
    if (uniqueTests.length > 0) return uniqueTests;
    return dedupe(
      output.split('\n').filter(line => /\b(?:SyntaxError|TypeError|ReferenceError|AssertionError|Error):/.test(line)),
    );
  }

  if (kind === 'tsc') {
    const errors = [];
    for (const line of output.split('\n')) {
      if (/^.+?\(\d+,\d+\):\s+error TS\d+:\s+.+$/.test(line) || /^error TS\d+:\s+.+$/.test(line)) {
        errors.push(line.trim());
      }
    }
    return dedupe(errors);
  }

  return dedupe(output.split('\n').filter(line => /\berror\b/i.test(line)));
}

function inlineCode(text) {
  const runs = text.match(/`+/g);
  const fence = runs ? '`'.repeat(Math.max(...runs.map(r => r.length)) + 1) : '`';
  const padded = text.startsWith('`') || text.endsWith('`') ? ` ${text} ` : text;
  return `${fence}${padded}${fence}`;
}

export function countCargoTestsRun(rawOutput) {
  const output = stripAnsi(rawOutput).replace(/\r\n/g, '\n');
  let total = 0;
  for (const match of output.matchAll(/^running\s+(\d+)\s+tests?\s*$/gm)) {
    total += Number(match[1]);
  }
  return total;
}

export function formatSummary({ step, kind, filter, exitCode, items, maxItems = MAX_SUMMARY_ITEMS }) {
  const heading = filter ? `### Failed: ${step} (${inlineCode(filter)}) — exit ${exitCode}` : `### Failed: ${step} — exit ${exitCode}`;
  const lines = [heading];
  if (items.length === 0) {
    lines.push(`- ${inlineCode(`${kind} exited with status ${exitCode}`)}`);
  } else {
    for (const item of items.slice(0, maxItems)) {
      lines.push(`- ${inlineCode(item)}`);
    }
    if (items.length > maxItems) {
      lines.push(`- ... and ${items.length - maxItems} more`);
    }
  }
  return `${lines.join('\n')}\n\n`;
}

function parseMaxItems(raw) {
  if (typeof raw !== 'string' || !/^[1-9]\d*$/.test(raw)) {
    throw new Error(`--max-items must be a positive integer, got: ${raw ?? ''}`);
  }
  const value = Number(raw);
  if (!Number.isSafeInteger(value)) {
    throw new Error(`--max-items must be a positive integer, got: ${raw}`);
  }
  return value;
}

export function parseArgs(argv) {
  const sep = argv.indexOf('--');
  if (sep < 0 || sep === argv.length - 1) {
    throw new Error('Usage: ci-app-summary.mjs --step <name> --kind <cargo|node-test|tsc|command> [--filter <filter>] [--max-items <n>] -- <cmd...>');
  }
  let step = '';
  let kind = 'command';
  let filter = '';
  let maxItems = MAX_SUMMARY_ITEMS;
  for (let i = 0; i < sep; i += 1) {
    const arg = argv[i];
    if (arg === '--step') step = argv[++i] ?? '';
    else if (arg === '--kind') kind = argv[++i] ?? '';
    else if (arg === '--filter') filter = argv[++i] ?? '';
    else if (arg === '--max-items') {
      if (i + 1 >= sep) throw new Error('--max-items requires a positive integer');
      maxItems = parseMaxItems(argv[++i]);
    } else throw new Error(`Unknown option: ${arg}`);
  }
  if (!step) throw new Error('--step is required');
  if (!['cargo', 'node-test', 'tsc', 'command'].includes(kind)) {
    throw new Error(`Unsupported --kind: ${kind}`);
  }
  return { step, kind, filter, maxItems, command: argv[sep + 1], commandArgs: argv.slice(sep + 2) };
}

async function main() {
  const { step, kind, filter, maxItems, command, commandArgs } = parseArgs(process.argv.slice(2));
  // Each stream is parsed on its own: interleaved chunks would split a line such as `test name ... FAILED`.
  const stdoutChunks = [];
  const stderrChunks = [];
  const child = spawn(command, commandArgs, { stdio: ['inherit', 'pipe', 'pipe'] });
  child.stdout.on('data', chunk => {
    process.stdout.write(chunk);
    stdoutChunks.push(chunk);
  });
  child.stderr.on('data', chunk => {
    process.stderr.write(chunk);
    stderrChunks.push(chunk);
  });
  const rawExitCode = await new Promise((resolve, reject) => {
    child.on('error', reject);
    child.on('close', (code, signal) => {
      if (typeof code === 'number') resolve(code);
      else resolve(signal ? 1 : 1);
    });
  });
  const stdoutText = Buffer.concat(stdoutChunks).toString('utf8');
  const stderrText = Buffer.concat(stderrChunks).toString('utf8');
  let exitCode = rawExitCode;
  let zeroMatchMessage = '';
  const requiresNonZeroMatches = kind === 'cargo' && Boolean(filter) && !commandArgs.includes('--no-run');
  if (exitCode === 0 && requiresNonZeroMatches && countCargoTestsRun(stdoutText) === 0) {
    exitCode = 1;
    zeroMatchMessage = `cargo test matched 0 tests for filter "${filter}"`;
    process.stderr.write(`ci-app-summary: ${zeroMatchMessage}\n`);
  }
  if (exitCode !== 0 && process.env.GITHUB_STEP_SUMMARY) {
    const output = `${stdoutText}\n${stderrText}`;
    const items = zeroMatchMessage ? [zeroMatchMessage] : extractFailures(kind, output);
    appendFileSync(process.env.GITHUB_STEP_SUMMARY, formatSummary({ step, kind, filter, exitCode, items, maxItems }), 'utf8');
  }
  // Not process.exit(): it would drop log output still queued on a pipe, right where the failure details are.
  process.exitCode = exitCode;
}

if (process.argv[1] && realpathSync(fileURLToPath(import.meta.url)) === realpathSync(process.argv[1])) {
  main().catch(error => {
    process.stderr.write(`ci-app-summary: ${error.message}\n`);
    process.exitCode = 1;
  });
}
