// Regression tests for scripts/test-watchdog.mjs and the --watchdog switch in
// scripts/run-rust-tests.mjs.
//
// The important case is the negative one: a child that prints a few libtest
// lines and then hangs must produce a stack (or an explicit capture failure),
// the stall duration, and a non-zero exit — and the whole run must end, not
// hang. A test-level `{ timeout }` alone is not enough for that: when the
// watchdog itself is broken, the parked child and the watchdog's own interval
// keep the event loop alive, so node marks the test failed and then waits
// forever. The two parked-child cases therefore run the watchdog in their own
// process group and kill that group at their budget; the `{ timeout }` on each
// test is the outer belt.
//
// `node --test scripts/tests/test-rust-test-watchdog.mjs`
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { parseWatchdogArgs, runMonitored } from '../test-watchdog.mjs';

const SCRIPTS = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const WATCHDOG = join(SCRIPTS, 'test-watchdog.mjs');
const RUNNER = join(SCRIPTS, 'run-rust-tests.mjs');
const isWindows = process.platform === 'win32';
// A healthy parked-child run takes ~4 s (2 s window + 1 s sample). The budget
// only decides how long a *broken* watchdog may hang before it is killed and
// reported; it leaves room for Linux's gdb fallback (30 s inside the capture).
// The two budgets sum below the 90 s outer limit even when both cases regress.
const TEST_TIMEOUT_MS = 90_000;
const HANG_BUDGET_MS = 40_000; // 2 s window + up to 30 s gdb + slack
const FAILURE_BUDGET_MS = 20_000; // injected capture failure: no stack to take

const tempDirs = [];
function tempDir(prefix) {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}
test.after(() => {
  for (const dir of tempDirs) rmSync(dir, { recursive: true, force: true });
});

const GREEN_LIBTEST_OUTPUT = `process.stdout.write('running 2 tests\\n');
process.stdout.write('test fake::alpha ... ok\\n');
process.stdout.write('test fake::beta ... ok\\n');
process.stdout.write('\\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\\n');
`;

/** Stand-in for the test binary: prints progress lines and exits green. */
function greenDriver(dir) {
  const driver = join(dir, 'green.mjs');
  writeFileSync(driver, GREEN_LIBTEST_OUTPUT);
  return driver;
}

/**
 * Stand-in for cargo: spawns a test-binary stand-in that prints two progress
 * lines and then parks for an hour, then waits for it like cargo does. The
 * watchdog threshold is 2 s, so the hour is never actually waited out; the
 * parked pid is written next to the driver so the test can prove it was killed.
 */
function hangingDriver(dir) {
  const driver = join(dir, 'hanging.mjs');
  const pidFile = join(dir, 'binary.pid');
  writeFileSync(
    driver,
    `import { spawn } from 'node:child_process';
import { writeFileSync } from 'node:fs';
const binary = spawn(process.execPath, ['-e', \`
process.stdout.write('running 4 tests\\\\n');
process.stdout.write('test fake::one ... ok\\\\n');
process.stdout.write('test fake::two ... ok\\\\n');
setTimeout(() => {}, 3600 * 1000);
\`], { stdio: 'inherit' });
writeFileSync(${JSON.stringify(pidFile)}, String(binary.pid));
binary.on('exit', (code) => process.exit(code ?? 0));
setTimeout(() => {}, 3600 * 1000);
`,
  );
  return { driver, pidFile };
}

/** A `cargo` on PATH: refuses the nextest probe, otherwise reports a tiny green run. */
function fakeCargo(dir) {
  if (isWindows) {
    writeFileSync(
      join(dir, 'cargo.cmd'),
      [
        '@echo off',
        'if "%1"=="nextest" exit /b 1',
        'echo running 2 tests',
        'echo test fake::alpha ... ok',
        'echo test fake::beta ... ok',
        'echo.',
        'echo test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out',
        'exit /b 0',
        '',
      ].join('\r\n'),
    );
    return;
  }
  const cargo = join(dir, 'cargo');
  writeFileSync(
    cargo,
    `#!/bin/sh
if [ "$1" = "nextest" ]; then exit 1; fi
echo "running 2 tests"
echo "test fake::alpha ... ok"
echo "test fake::beta ... ok"
echo ""
echo "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
exit 0
`,
  );
  chmodSync(cargo, 0o755);
}

function pathWith(dir) {
  const sep = isWindows ? ';' : ':';
  return `${dir}${sep}${process.env.PATH ?? ''}`;
}

/** A `cargo` whose nextest subcommand records the arguments it was invoked with. */
function fakeNextestCargo(dir, logFile) {
  const driver = join(dir, 'fake-nextest-cargo.mjs');
  writeFileSync(
    driver,
    `import { appendFileSync } from 'node:fs';
const args = process.argv.slice(2);
if (args[0] === 'nextest' && args[1] === '--version') process.exit(0);
if (args[0] === 'nextest' && args[1] === 'run' && args.includes('--help')) {
  process.stdout.write('      --tool-config-file <TOOL:ABS_PATH>\\n');
  process.exit(0);
}
if (args[0] === 'nextest' && args[1] === 'run') {
  appendFileSync(${JSON.stringify(logFile)}, args.join(' ') + '\\n');
  process.stdout.write('    Starting 1 test across 1 binary\\n        PASS [   0.001s] (1/1) fake::ok\\n     Summary [   0.001s] 1 test run: 1 passed, 0 skipped\\n');
  process.exit(0);
}
process.exit(2);
`,
  );
  if (isWindows) {
    writeFileSync(join(dir, 'cargo.cmd'), `@echo off\r\n"${process.execPath}" "${driver}" %*\r\n`);
    return;
  }
  const cargo = join(dir, 'cargo');
  writeFileSync(cargo, `#!/bin/sh\nexec "${process.execPath}" "${driver}" "$@"\n`);
  chmodSync(cargo, 0o755);
}

function isGone(pid) {
  try {
    process.kill(pid, 0);
    return false;
  } catch {
    return true;
  }
}

function collector() {
  const lines = [];
  return { lines, stream: { write: (chunk) => lines.push(chunk.toString()) } };
}

/**
 * Runs one watchdog invocation in a child process. The watchdog must stop the
 * parked run itself; if it does not, `runWatchdogInChild` kills the process
 * group and fails the test instead of leaving a hang behind.
 */
function watchdogRunner(dir) {
  const runner = join(dir, 'watchdog-runner.mjs');
  writeFileSync(
    runner,
    `const config = JSON.parse(process.argv[2]);
const { runMonitored } = await import(config.module);
const result = await runMonitored({
  command: process.execPath,
  args: [config.driver],
  stallSeconds: config.stallSeconds,
  captureSeconds: config.captureSeconds,
  outDir: config.outDir,
  ...(config.captureFailure ? { captureStack: () => ({ ok: false, reason: config.captureFailure }) } : {}),
});
process.stdout.write(JSON.stringify(result) + '\\n');
process.exitCode = result.exitCode;
`,
  );
  return runner;
}

async function runWatchdogInChild(config, budgetMs) {
  const child = spawn(process.execPath, [watchdogRunner(config.dir), JSON.stringify({ ...config, module: WATCHDOG })], {
    stdio: ['ignore', 'pipe', 'pipe'],
    detached: !isWindows,
  });
  const stdout = [];
  const stderr = [];
  child.stdout.on('data', (chunk) => stdout.push(chunk.toString()));
  child.stderr.on('data', (chunk) => stderr.push(chunk.toString()));
  const closed = new Promise((resolve) => child.on('close', (code, signal) => resolve({ code, signal })));
  let timer;
  const expired = new Promise((resolve) => {
    timer = setTimeout(() => resolve({ expired: true }), budgetMs);
  });
  const outcome = await Promise.race([closed, expired]);
  clearTimeout(timer);

  if (outcome.expired) {
    killProcessGroup(child.pid);
    await Promise.race([closed, new Promise((resolve) => setTimeout(resolve, 3000))]);
    throw new Error(
      `the watchdog did not exit within ${budgetMs}ms: a stall must stop the run and exit non-zero, not hang`,
    );
  }
  return { exitCode: outcome.code, exitSignal: outcome.signal, stdout: stdout.join(''), stderr: stderr.join('') };
}

function killProcessGroup(pid) {
  if (isWindows) {
    spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' });
    return;
  }
  try {
    process.kill(-pid, 'SIGKILL');
  } catch {
    try {
      process.kill(pid, 'SIGKILL');
    } catch {
      // Already gone.
    }
  }
}

/** The runner writes the watchdog's result as the last stdout line. */
function watchdogResult(run) {
  const lines = run.stdout.trim().split('\n');
  return JSON.parse(lines[lines.length - 1]);
}

test('the switch is stripped from cargo args and off by default', () => {
  const plain = parseWatchdogArgs(['-p', 'future-agent', '--lib', '--', '--exact', 'foo']);
  assert.equal(plain.options.enabled, false);
  assert.deepEqual(plain.args, ['-p', 'future-agent', '--lib', '--', '--exact', 'foo']);

  const watched = parseWatchdogArgs(['-p', 'future-agent', '--lib', '--watchdog', '--watchdog-stall', '2', '--watchdog-capture=1']);
  assert.equal(watched.options.enabled, true);
  assert.equal(watched.options.stallSeconds, 2);
  assert.equal(watched.options.captureSeconds, 1);
  assert.deepEqual(watched.args, ['-p', 'future-agent', '--lib']);

  // libtest arguments after `--` are never ours.
  assert.deepEqual(parseWatchdogArgs(['--watchdog', '--', '--watchdog']).args, ['--', '--watchdog']);

  assert.throws(() => parseWatchdogArgs(['--watchdog-stall', 'soon']), /positive number/);
  assert.throws(() => parseWatchdogArgs(['--watchdog=0']), /positive number/);
});

test('a hanging child gets a stack (or a stated failure), the stall duration and a non-zero exit', { timeout: TEST_TIMEOUT_MS }, async () => {
  const dir = tempDir('watchdog-hang-');
  const { driver, pidFile } = hangingDriver(dir);
  const started = Date.now();

  const run = await runWatchdogInChild({
    dir,
    driver,
    stallSeconds: 2,
    captureSeconds: 1,
    outDir: join(dir, 'stacks'),
  }, HANG_BUDGET_MS);

  const elapsed = (Date.now() - started) / 1000;
  const result = watchdogResult(run);
  const text = run.stderr;
  assert.equal(result.stalled, true);
  assert.equal(result.exitCode, 124);
  assert.equal(run.exitCode, 124);
  assert.match(text, /\[watchdog\] STALL: no completed test for \d+\.\d+s/);
  assert.match(text, /\[watchdog\] stall duration: \d+\.\d+s/);
  assert.match(text, /last completed test: fake::two/);
  // Either a real capture or an explicit reason — never silence.
  assert.ok(/\[watchdog\] stack saved: .+\.log/.test(text) || /\[watchdog\] stack capture FAILED: .+/.test(text), text);
  if (process.platform === 'darwin') {
    assert.match(text, /\[watchdog\] stack saved: .+\.log/);
    assert.ok(readFileSync(result.stackFile, 'utf8').length > 0);
  }
  // Forwarded bytes are untouched.
  assert.match(run.stdout, /test fake::two \.\.\. ok/);
  // It stopped the run instead of leaving the parked child behind.
  const parked = Number(readFileSync(pidFile, 'utf8'));
  for (let i = 0; i < 40 && !isGone(parked); i += 1) await new Promise((resolve) => setTimeout(resolve, 50));
  assert.ok(isGone(parked), `test binary ${parked} survived the watchdog`);
  assert.ok(elapsed < 60, `watchdog took ${elapsed}s`);
});

test('a capture failure is reported with its reason and still exits non-zero', { timeout: TEST_TIMEOUT_MS }, async () => {
  const dir = tempDir('watchdog-fail-');
  const { driver } = hangingDriver(dir);

  const run = await runWatchdogInChild({
    dir,
    driver,
    stallSeconds: 2,
    captureSeconds: 1,
    outDir: join(dir, 'stacks'),
    captureFailure: 'simulated: sample is not installed',
  }, FAILURE_BUDGET_MS);

  const result = watchdogResult(run);
  assert.equal(result.stalled, true);
  assert.equal(result.exitCode, 124);
  assert.equal(run.exitCode, 124);
  assert.match(run.stderr, /\[watchdog\] stall duration: \d+\.\d+s/);
  assert.match(run.stderr, /\[watchdog\] stack capture FAILED: simulated: sample is not installed/);
});

test('without a stall the wrapper output and exit code are identical', () => {
  const dir = tempDir('watchdog-passthrough-');
  fakeCargo(dir);
  const env = { ...process.env, PATH: pathWith(dir) };
  const args = [RUNNER, '-p', 'future-agent', '--lib'];

  const plain = spawnSync(process.execPath, args, { encoding: 'utf8', env });
  const watched = spawnSync(process.execPath, [...args, '--watchdog'], { encoding: 'utf8', env });
  assert.equal(plain.error, undefined);
  assert.equal(watched.error, undefined);
  assert.equal(plain.status, 0);
  assert.equal(watched.status, plain.status);
  assert.equal(watched.stdout, plain.stdout);
  assert.equal(watched.stderr, plain.stderr);
});

test('the watchdog leaves a green run green and does not invent a stall', async () => {
  const dir = tempDir('watchdog-green-');
  const stdout = collector();
  const result = await runMonitored({
    command: process.execPath,
    args: [greenDriver(dir)],
    stallSeconds: 2,
    captureSeconds: 1,
    outDir: join(dir, 'stacks'),
    io: { out: stdout.stream, err: stdout.stream, report: stdout.stream },
  });
  assert.equal(result.stalled, false);
  assert.equal(result.exitCode, 0);
  assert.match(stdout.lines.join(''), /test result: ok\. 2 passed/);
});

test('the nextest path injects the slow-test config and the environment switch removes it', { skip: isWindows ? 'the fake cargo is a .cmd shim; the runner spawns cargo without a shell' : false }, () => {
  const dir = tempDir('watchdog-nextest-');
  const log = join(dir, 'nextest-args.log');
  fakeNextestCargo(dir, log);
  const env = { ...process.env, PATH: pathWith(dir) };

  const on = spawnSync(process.execPath, [RUNNER, '-p', 'fake'], { encoding: 'utf8', env });
  assert.equal(on.error, undefined);
  assert.equal(on.status, 0);
  assert.match(
    on.stdout,
    /\$ cargo nextest run --no-fail-fast --no-tests=pass --tool-config-file future-test-watchdog:.+nextest-watchdog\.toml -p fake/,
  );
  assert.match(readFileSync(log, 'utf8').trim().split('\n').pop(), /--tool-config-file future-test-watchdog:.+nextest-watchdog\.toml/);

  const off = spawnSync(process.execPath, [RUNNER, '-p', 'fake'], { encoding: 'utf8', env: { ...env, RUST_TEST_SLOW_TERMINATE: '0' } });
  assert.equal(off.status, 0);
  assert.match(off.stdout, /slow-test termination disabled \(RUST_TEST_SLOW_TERMINATE=0\)/);
  assert.match(off.stdout, /\$ cargo nextest run --no-fail-fast --no-tests=pass -p fake/);
  assert.doesNotMatch(readFileSync(log, 'utf8').trim().split('\n').pop(), /--tool-config-file/);
});

test('the cargo-test stall watchdog is on by default and the environment switch turns it off', { skip: isWindows ? 'the fake cargo is a .cmd shim; the runner spawns cargo without a shell' : false }, () => {
  const dir = tempDir('watchdog-stall-default-');
  fakeCargo(dir);
  const env = { ...process.env, PATH: pathWith(dir) };

  const on = spawnSync(process.execPath, [RUNNER, '-p', 'fake'], { encoding: 'utf8', env });
  assert.equal(on.error, undefined);
  assert.equal(on.status, 0);
  assert.doesNotMatch(on.stdout, /stall watchdog disabled/);

  const off = spawnSync(process.execPath, [RUNNER, '-p', 'fake'], { encoding: 'utf8', env: { ...env, RUST_TEST_STALL_WATCHDOG: '0' } });
  assert.equal(off.status, 0);
  assert.match(off.stdout, /stall watchdog disabled \(RUST_TEST_STALL_WATCHDOG=0\)/);
});

test('bad flag values exit 2 with a reason', () => {
  const run = spawnSync(process.execPath, [RUNNER, '--watchdog-stall', 'nope'], { encoding: 'utf8' });
  assert.equal(run.status, 2);
  assert.match(run.stderr, /needs a positive number/);
});
