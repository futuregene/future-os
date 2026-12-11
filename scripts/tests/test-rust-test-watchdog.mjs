// Regression tests for scripts/test-watchdog.mjs and the --watchdog switch in
// scripts/run-rust-tests.mjs.
//
// The important case is the negative one: a child that prints a few libtest
// lines and then hangs must produce a stack (or an explicit capture failure),
// the stall duration, and a non-zero exit — within the test's own budget, not
// after the hang would have ended.
//
// `node --test scripts/tests/test-rust-test-watchdog.mjs`
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { parseWatchdogArgs, runMonitored } from '../test-watchdog.mjs';

const SCRIPTS = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const RUNNER = join(SCRIPTS, 'run-rust-tests.mjs');
const isWindows = process.platform === 'win32';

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

test('a hanging child gets a stack (or a stated failure), the stall duration and a non-zero exit', async () => {
  const dir = tempDir('watchdog-hang-');
  const { driver, pidFile } = hangingDriver(dir);
  const stdout = collector();
  const report = collector();
  const started = Date.now();

  const result = await runMonitored({
    command: process.execPath,
    args: [driver],
    stallSeconds: 2,
    captureSeconds: 1,
    outDir: join(dir, 'stacks'),
    io: { out: stdout.stream, err: stdout.stream, report: report.stream },
  });

  const elapsed = (Date.now() - started) / 1000;
  const text = report.lines.join('');
  assert.equal(result.stalled, true);
  assert.notEqual(result.exitCode, 0);
  assert.equal(result.exitCode, 124);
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
  assert.match(stdout.lines.join(''), /test fake::two \.\.\. ok/);
  // It stopped the run instead of leaving the parked child behind.
  const parked = Number(readFileSync(pidFile, 'utf8'));
  for (let i = 0; i < 40 && !isGone(parked); i += 1) await new Promise((resolve) => setTimeout(resolve, 50));
  assert.ok(isGone(parked), `test binary ${parked} survived the watchdog`);
  assert.ok(elapsed < 60, `watchdog took ${elapsed}s`);
});

test('a capture failure is reported with its reason and still exits non-zero', async () => {
  const dir = tempDir('watchdog-fail-');
  const { driver } = hangingDriver(dir);
  const stdout = collector();
  const report = collector();

  const result = await runMonitored({
    command: process.execPath,
    args: [driver],
    stallSeconds: 2,
    captureSeconds: 1,
    outDir: join(dir, 'stacks'),
    io: { out: stdout.stream, err: stdout.stream, report: report.stream },
    captureStack: () => ({ ok: false, reason: 'simulated: sample is not installed' }),
  });

  const text = report.lines.join('');
  assert.equal(result.exitCode, 124);
  assert.match(text, /\[watchdog\] stall duration: \d+\.\d+s/);
  assert.match(text, /\[watchdog\] stack capture FAILED: simulated: sample is not installed/);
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

test('bad flag values exit 2 with a reason', () => {
  const run = spawnSync(process.execPath, [RUNNER, '--watchdog-stall', 'nope'], { encoding: 'utf8' });
  assert.equal(run.status, 2);
  assert.match(run.stderr, /needs a positive number/);
});
