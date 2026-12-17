#!/usr/bin/env node
// Run the workspace test targets through cargo nextest when it is installed,
// and through `cargo test` otherwise.
//
// Why this exists: libtest runs one test *binary* at a time and only parallelises
// within it, so a lane's wall time is set by its single slowest binary no matter
// how many cores the machine has. cargo nextest schedules every test from every
// binary in one pool with one process per test. Measured in this workspace on a
// 32-core Mac, `future-goal` (1301 tests, warm): nextest 8-9 s against
// `cargo test --no-fail-fast` 50 s.
//
// It is a fallback rather than a hard requirement because nextest is a developer
// tool, not a build dependency: `make test-agent` on a fresh clone must work
// before anyone installs it. CI is the opposite — there nextest is pinned and
// installed by scripts/ci/setup-rust.mjs and a missing binary fails the job
// (scripts/ci/rust-checks.mjs calls cargo nextest directly).
//
// Hang protection, on both paths:
// - nextest: `--tool-config-file` injects scripts/nextest-watchdog.toml, which
//   terminates a test that runs longer than 120 s, names it, and fails the run.
//   RUST_TEST_SLOW_TERMINATE=0 turns this off.
// - `cargo test`: the stall watchdog in test-watchdog.mjs is on by default (a
//   suite-wide silence of 120 s gets stack samples and a non-zero exit).
//   RUST_TEST_STALL_WATCHDOG=0 turns this off; `--watchdog` forces this path
//   even when nextest is installed.
import { spawnSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseWatchdogArgs, runMonitored } from './test-watchdog.mjs';

const SCRIPTS_DIR = dirname(fileURLToPath(import.meta.url));
const NEXTEST_WATCHDOG_CONFIG = join(SCRIPTS_DIR, 'nextest-watchdog.toml');
const SLOW_TERMINATE_ENV = 'RUST_TEST_SLOW_TERMINATE';
const STALL_WATCHDOG_ENV = 'RUST_TEST_STALL_WATCHDOG';

// `--no-fail-fast` is nextest's default; `--no-tests=pass` keeps libtest's
// behaviour where a package with no tests is not a failure. Both are also what
// the CI lane passes, so a local run and a CI run agree on semantics.
const NEXTEST_ARGS = ['nextest', 'run', '--no-fail-fast', '--no-tests=pass'];

let parsed;
try {
  parsed = parseWatchdogArgs(process.argv.slice(2));
} catch (error) {
  console.error(`run-rust-tests: ${error.message}`);
  process.exit(2);
}
const { args, options } = parsed;

const probe = spawnSync('cargo', ['nextest', '--version'], { stdio: 'ignore' });
const useNextest = probe.status === 0;
// An explicit --watchdog wins over the environment switch.
const watchdogEnabled = options.enabled || process.env[STALL_WATCHDOG_ENV] !== '0';

if (!useNextest) {
  console.log('cargo-nextest not installed: falling back to `cargo test` (slower).');
  console.log('Install it with `brew install cargo-nextest` or `cargo install cargo-nextest --locked`.');
}

if (options.enabled || !useNextest) {
  // The watchdog reads libtest's progress lines, so --watchdog drives
  // `cargo test` regardless of nextest being installed. Say so rather than
  // silently switching runners.
  if (options.enabled && useNextest) {
    console.log('--watchdog drives `cargo test` (libtest progress lines), not cargo-nextest.');
  }
  const argv = ['test', ...args];
  console.log(`$ cargo ${argv.join(' ')}`);
  if (watchdogEnabled) {
    const result = await runMonitored({
      command: 'cargo',
      args: argv,
      env: process.env,
      stallSeconds: options.stallSeconds,
      captureSeconds: options.captureSeconds,
      outDir: options.outDir,
    });
    process.exit(result.exitCode);
  }
  console.log(`stall watchdog disabled (${STALL_WATCHDOG_ENV}=0).`);
  const run = spawnSync('cargo', argv, { stdio: 'inherit' });
  if (run.error) throw run.error;
  process.exit(run.status ?? 1);
}

// nextest path. The slow-test termination config is a tool config so a
// workspace `.config/nextest.toml` (or a user profile) still wins over it.
const nextestArgs = [...NEXTEST_ARGS];
if (process.env[SLOW_TERMINATE_ENV] === '0') {
  console.log(`slow-test termination disabled (${SLOW_TERMINATE_ENV}=0).`);
} else if (nextestSupportsToolConfig()) {
  nextestArgs.push('--tool-config-file', `future-test-watchdog:${NEXTEST_WATCHDOG_CONFIG}`);
} else {
  console.log(
    `cargo-nextest has no --tool-config-file: slow-test termination is not applied. ` +
      `Upgrade cargo-nextest, or set ${SLOW_TERMINATE_ENV}=0 to silence this.`,
  );
}

// Arguments are passed through unchanged: nextest accepts the same `-p`/`--test`
// selection as cargo, and anything after `--` keeps its libtest meaning because
// nextest emulates those arguments.
const argv = [...nextestArgs, ...args];
console.log(`$ cargo ${argv.join(' ')}`);
const run = spawnSync('cargo', argv, { stdio: 'inherit' });
if (run.error) throw run.error;
process.exit(run.status ?? 1);

function nextestSupportsToolConfig() {
  // Older nextest releases predate --tool-config-file; probe rather than fail.
  const help = spawnSync('cargo', ['nextest', 'run', '--help'], { encoding: 'utf8' });
  return help.status === 0 && typeof help.stdout === 'string' && help.stdout.includes('--tool-config-file');
}
