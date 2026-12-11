// Stall watchdog for a libtest run (`cargo test -p future-agent --lib`).
//
// Why this exists: that suite (≈3.4k cases, ~140 s warm) hangs as a whole now
// and then, and the hang leaves no evidence behind — the run just eats a tool
// timeout and the next attempt re-rolls the dice. The 2026-11-24 report
// (/Users/geilige/session-supervisor/reports/home-lock-starvation-2026-11-24.md)
// established that the suite can stop making progress on an unbounded wait
// while other test threads pile up behind it, and recommended exactly this:
// on N seconds without a completed test, sample the *test binary* and exit
// non-zero with the stack path.
//
// It only observes. Nothing here changes which tests run, how many threads they
// get, or their result. Without `--watchdog` run-rust-tests.mjs keeps its old
// behaviour byte for byte.

import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const DEFAULT_STALL_SECONDS = 120;
export const DEFAULT_CAPTURE_SECONDS = 5;
// Same convention as coreutils `timeout`: the wrapped command was killed, not
// failed, so a script (or a person) can tell the two apart.
export const STALL_EXIT_CODE = 124;

const REPO_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');

/**
 * Recognised wrapper flags. Everything else is handed to cargo untouched, and
 * nothing after a `--` is ever inspected (it belongs to libtest).
 */
export function parseWatchdogArgs(argv) {
  const args = [];
  const options = {
    enabled: false,
    stallSeconds: DEFAULT_STALL_SECONDS,
    captureSeconds: DEFAULT_CAPTURE_SECONDS,
    outDir: join(REPO_ROOT, 'target', 'test-watchdog'),
  };
  const takeValue = (flag, raw) => {
    const value = raw.trim();
    const parsed = Number(value);
    if (!value || !Number.isFinite(parsed) || parsed <= 0) {
      throw new Error(`${flag} needs a positive number, got ${JSON.stringify(raw)}`);
    }
    return parsed;
  };

  let passthrough = false;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (passthrough) {
      args.push(arg);
      continue;
    }
    if (arg === '--') {
      passthrough = true;
      args.push(arg);
      continue;
    }
    const [name, inline] = arg.includes('=') ? [arg.slice(0, arg.indexOf('=')), arg.slice(arg.indexOf('=') + 1)] : [arg, undefined];
    const value = inline ?? argv[i + 1];
    switch (name) {
      case '--watchdog':
        options.enabled = true;
        if (inline !== undefined) options.stallSeconds = takeValue(name, inline);
        break;
      case '--watchdog-stall':
        if (inline === undefined) i += 1;
        options.stallSeconds = takeValue(name, value ?? '');
        options.enabled = true;
        break;
      case '--watchdog-capture':
        if (inline === undefined) i += 1;
        options.captureSeconds = takeValue(name, value ?? '');
        options.enabled = true;
        break;
      case '--watchdog-dir':
        if (inline === undefined) i += 1;
        if (!value) throw new Error('--watchdog-dir needs a path');
        options.outDir = resolve(value);
        options.enabled = true;
        break;
      default:
        args.push(arg);
    }
  }
  return { args, options };
}

/**
 * Run `command args` while watching stdout for libtest progress lines.
 *
 * The child's stdout is piped through unchanged (same bytes, same order); only
 * the stall decision is ours. Diagnostics go to `io.report` (stderr by default)
 * so a caller can keep stdout machine-clean.
 *
 * @returns {Promise<{exitCode:number, stalled:boolean, stackFile?:string}>}
 */
export async function runMonitored({
  command,
  args,
  env = process.env,
  cwd,
  stallSeconds = DEFAULT_STALL_SECONDS,
  captureSeconds = DEFAULT_CAPTURE_SECONDS,
  outDir,
  io = {},
  captureStack = nativeCapture,
}) {
  const out = io.out ?? process.stdout;
  const err = io.err ?? process.stderr;
  const report = io.report ?? process.stderr;
  const say = (line) => report.write(`${line}\n`);

  const child = spawn(command, args, { stdio: ['inherit', 'pipe', 'pipe'], env, cwd });
  let lastProgressAt = Date.now();
  let armed = false;
  let stalled = false;
  let lastCompleted = null;
  let lastCompletedAt = null;
  let lastStarted = null;
  let pendingLine = '';
  let exitInfo = null;
  let settled = false;
  let resolveDone;
  const done = new Promise((resolve) => {
    resolveDone = resolve;
  });

  const noteTestLine = (line) => {
    if (/^running \d+ tests?$/.test(line)) {
      armed = true;
      lastProgressAt = Date.now();
      return;
    }
    const completed = line.match(/^test (.+?) \.\.\. (?:ok|FAILED|ignored|bench: .*)$/);
    if (completed) {
      armed = true;
      lastCompleted = completed[1];
      lastCompletedAt = Date.now();
      lastProgressAt = lastCompletedAt;
      lastStarted = null;
      return;
    }
    // `--test-threads=1` prints the name before running it, with no result yet.
    const started = line.match(/^test (.+?) \.\.\. $/);
    if (started) {
      armed = true;
      lastStarted = started[1];
      lastProgressAt = Date.now();
    }
  };

  const onChunk = (chunk) => {
    out.write(chunk);
    pendingLine += chunk.toString('utf8');
    const lines = pendingLine.split('\n');
    pendingLine = lines.pop();
    for (const line of lines) noteTestLine(line);
    // A partial line without a trailing newline can still be the only sign of
    // progress in single-threaded mode.
    if (pendingLine) noteTestLine(pendingLine);
  };

  child.stdout.on('data', onChunk);
  child.stderr.on('data', (chunk) => err.write(chunk));

  child.on('error', (error) => {
    say(`[watchdog] could not start ${command}: ${error.message}`);
    if (!settled) {
      settled = true;
      resolveDone({ exitCode: 1, stalled: false });
    }
  });

  child.on('close', (code, signal) => {
    exitInfo = { code, signal };
    if (!settled && !stalled) {
      settled = true;
      resolveDone({ exitCode: code ?? (signal ? 1 : 1), stalled: false });
    }
  });

  const timer = setInterval(async () => {
    if (settled || stalled || !armed) return;
    const stalledFor = Date.now() - lastProgressAt;
    if (stalledFor < stallSeconds * 1000) return;
    stalled = true;
    clearInterval(timer);

    const seconds = (stalledFor / 1000).toFixed(1);
    const lastCompletedAgo = lastCompletedAt == null ? null : ((Date.now() - lastCompletedAt) / 1000).toFixed(1);
    say('');
    say(`[watchdog] STALL: no completed test for ${seconds}s (threshold ${stallSeconds}s)`);
    if (lastCompleted) {
      say(`[watchdog] last completed test: ${lastCompleted}${lastCompletedAgo ? ` (${lastCompletedAgo}s before the stall)` : ''}`);
    } else {
      say('[watchdog] last completed test: unknown (nothing completed before the stall)');
    }
    say(
      lastStarted
        ? `[watchdog] last started test: ${lastStarted}`
        : '[watchdog] last started test: unknown (parallel libtest prints a test only when it finishes; the stack below names the threads that are running)',
    );

    const pids = findTestBinaryPids(child.pid, report);
    let capture = { ok: false, reason: 'no test-binary process was found, nothing to sample' };
    if (pids.length > 0) {
      const target = pids[0];
      say(`[watchdog] capturing stacks of pid ${target.pid} (${shortCommand(target.command)})`);
      try {
        capture = await captureStack({ pid: target.pid, seconds: captureSeconds, outDir, report });
      } catch (error) {
        capture = { ok: false, reason: `capture threw: ${error.message}` };
      }
      if (capture.ok) {
        const names = extractThreadTestNames(capture.text ?? '');
        say(`[watchdog] stack saved: ${capture.file} (${capture.tool}, ${captureSeconds}s)`);
        if (names.length > 0) say(`[watchdog] tests in flight on the stack: ${names.join(', ')}`);
      } else {
        say(`[watchdog] stack capture FAILED: ${capture.reason}`);
      }
    } else {
      say(`[watchdog] stack capture FAILED: ${capture.reason}`);
    }
    say(`[watchdog] stall duration: ${seconds}s`);

    if (!exitInfo) {
      say(`[watchdog] stopping the run (SIGTERM, then SIGKILL after 5s)`);
      killTree(child.pid, pids.map((p) => p.pid), 'SIGTERM');
      await waitForExit(() => exitInfo, 5000);
      if (!exitInfo) killTree(child.pid, pids.map((p) => p.pid), 'SIGKILL');
      await waitForExit(() => exitInfo, 3000);
    }
    say(`[watchdog] exit ${STALL_EXIT_CODE}: stalled run stopped, this is not a test result`);
    if (!settled) {
      settled = true;
      resolveDone({ exitCode: STALL_EXIT_CODE, stalled: true, stackFile: capture.ok ? capture.file : undefined });
    }
  }, 500);

  const result = await done;
  clearInterval(timer);
  return result;
}

async function waitForExit(probe, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (!probe() && Date.now() < deadline) {
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  return Boolean(probe());
}

/** `ps` is the one portable way to see cargo's children on macOS and Linux. */
function processTable() {
  try {
    const result = spawnSync('ps', ['-axo', 'pid=,ppid=,command='], { encoding: 'utf8', timeout: 5000 });
    if (result.error || result.status !== 0 || !result.stdout) return null;
    return result.stdout
      .split('\n')
      .map((line) => line.match(/^\s*(\d+)\s+(\d+)\s+(.*)$/))
      .filter(Boolean)
      .map((match) => ({ pid: Number(match[1]), ppid: Number(match[2]), command: match[3].trim() }));
  } catch {
    return null;
  }
}

const TEST_BINARY = /(?:^|[/\\])([A-Za-z0-9_][A-Za-z0-9_.-]*-[0-9a-f]{8,})(?:\s|$)/;

function findTestBinaryPids(rootPid, report) {
  const table = processTable();
  if (!table) {
    report.write('[watchdog] could not list processes (ps unavailable); stack capture will fail\n');
    return [];
  }
  const byParent = new Map();
  for (const row of table) {
    if (!byParent.has(row.ppid)) byParent.set(row.ppid, []);
    byParent.get(row.ppid).push(row);
  }
  const descendants = [];
  const queue = [rootPid];
  while (queue.length > 0) {
    for (const row of byParent.get(queue.shift()) ?? []) {
      descendants.push(row);
      queue.push(row.pid);
    }
  }
  if (descendants.length === 0) return [];
  // Cargo names the binary `<target>-<16 hex digits>`. Fall back to every
  // descendant so a differently named harness still produces a stack.
  const named = descendants.filter((row) => TEST_BINARY.test(row.command));
  return (named.length > 0 ? named : descendants).slice(0, 3);
}

function shortCommand(command) {
  const clean = command.replace(/\s+/g, ' ').trim();
  return clean.length > 100 ? `${clean.slice(0, 97)}…` : clean;
}

function killTree(rootPid, extraPids, signal) {
  if (process.platform === 'win32') {
    spawnSync('taskkill', ['/PID', String(rootPid), '/T', '/F'], { stdio: 'ignore' });
    return;
  }
  for (const pid of [...extraPids, rootPid]) {
    try {
      process.kill(pid, signal);
    } catch {
      // Already gone.
    }
  }
}

/** Best-effort: sample output names threads after the test they run. */
function extractThreadTestNames(text) {
  const names = new Set();
  for (const line of text.split('\n')) {
    const sample = line.match(/Thread_[^:]*:\s+([^\s]+::[^\s]+)/);
    const gdb = line.match(/"([^"]+::[^"]+)"/);
    const name = (sample ?? gdb)?.[1];
    if (name) names.add(name.replace(/\(.*$/, '').trim());
  }
  return [...names].slice(0, 8);
}

function tail(text, limit = 400) {
  const value = (text ?? '').trim();
  if (value.length <= limit) return value;
  return `…${value.slice(-limit)}`;
}

/**
 * Platform stack capture. Never throws: a failure carries the reason so the
 * watchdog can report it instead of dying quietly.
 */
export function nativeCapture({ pid, seconds, outDir }) {
  const dir = outDir ?? join(REPO_ROOT, 'target', 'test-watchdog');
  mkdirSync(dir, { recursive: true });
  const stamp = new Date().toISOString().replace(/[:.]/g, '-');
  const file = join(dir, `agent-test-stall-${stamp}.log`);

  if (process.platform === 'darwin') {
    const result = spawnSync('sample', [String(pid), String(seconds), '-file', file], {
      encoding: 'utf8',
      timeout: (seconds + 30) * 1000,
    });
    if (result.error) return { ok: false, reason: `sample could not run: ${result.error.message}` };
    if (result.status !== 0) return { ok: false, reason: `sample exited ${result.status}: ${tail(result.stderr) || 'no stderr'}` };
    if (!existsSync(file) || statSync(file).size === 0) return { ok: false, reason: 'sample produced no output file' };
    return { ok: true, file, tool: 'sample', text: readFileSync(file, 'utf8') };
  }

  if (process.platform === 'linux') {
    const attempts = [];
    const tools = [
      ['eu-stack', ['-p', String(pid)]],
      ['gdb', ['-p', String(pid), '-batch', '-ex', 'thread apply all bt']],
    ];
    for (const [tool, argv] of tools) {
      const result = spawnSync(tool, argv, { encoding: 'utf8', timeout: 30000 });
      if (result.error) {
        attempts.push(`${tool}: ${result.error.code === 'ENOENT' ? 'not found' : result.error.message}`);
        continue;
      }
      const text = `${result.stdout ?? ''}${result.stderr ?? ''}`;
      if (text.trim()) {
        writeFileSync(file, text);
        return { ok: true, file, tool, text };
      }
      attempts.push(`${tool}: exited ${result.status} with no output`);
    }
    return { ok: false, reason: attempts.join('; ') };
  }

  return { ok: false, reason: `stack capture is not implemented on ${process.platform}` };
}
