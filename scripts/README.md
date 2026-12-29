# scripts/

Repository automation scripts, organized by purpose. Cross-cutting helpers stay
at the root of this directory because the Makefile and the CI workflows invoke
them from there:

- `version.mjs` — single source of truth for the build version. `node scripts/version.mjs`
  prints it, `--set-bundle` injects it into bundle metadata, and the Rust `build.rs`
  files mirror its resolution logic.
- `npm-install-if-needed.mjs` — checks the workspace install stamp and runs `npm install`
  only when the dependency tree changed.
- `scan_replacement_chars.py` — read-only scan of the Agent's stored session deltas for
  U+FFFD, so "garbled output" can be traced to an upstream dropped character or to local
  byte damage. Run by hand when someone reports it; not part of CI. See
  [how to read a hit](../docs/guide/session-history.md#replacement-characters-in-stored-text).
- `run-rust-tests.mjs` — the Rust test runner behind `make test-agent` and friends: cargo
  nextest when installed, `cargo test` otherwise, with the same selection flags either way.
  Both paths are guarded against a hung suite — see
  [hang protection](#hang-protection-in-the-test-runner).
- `nextest-watchdog.toml` — the nextest profile the runner injects: a test running longer
  than 120 s is terminated, named and failed.
- `test-watchdog.mjs` — the stall watchdog the runner uses on the `cargo test` path; also
  runnable through its own CLI-free API (see below).

### Hang protection in the test runner

The suite can stop making progress as a whole: one test parks in an unbounded wait and the
rest pile up behind the `HOME_ENV_LOCK` it holds for its whole body (analysis:
`/Users/geilige/session-supervisor/reports/home-lock-starvation-2026-11-24.md`, §4.2.3).
A hung run used to eat the whole tool timeout and leave no evidence. Both runner paths now
stop it by default:

| Path | What stops it | Turn it off |
|---|---|---|
| cargo nextest (`make test-*` when nextest is installed) | a test that runs longer than **120 s** is terminated (`terminate-after = 1`, 10 s grace), named in the report, and fails the run | `RUST_TEST_SLOW_TERMINATE=0` |
| `cargo test` (fallback when nextest is absent, or `--watchdog`) | **120 s** with no completed test → stack samples of the test binary, last completed test, stall duration, exit `124` | `RUST_TEST_STALL_WATCHDOG=0` |

The thresholds count a test's or the suite's *own* silence, never compilation, and 120 s is
~35x the slowest test here (3.4 s) and shorter than the ~50 s the whole agent suite needs,
so a legitimate slow test does not hit either one. Injected nextest settings are a
*tool* config: a workspace `.config/nextest.toml` or a user profile still wins. An older
cargo-nextest without `--tool-config-file` prints a warning and runs unguarded.

#### nextest path

The runner passes `--tool-config-file future-test-watchdog:scripts/nextest-watchdog.toml`.
On a timeout nextest prints `TERMINATING`/`TIMEOUT` with the package and test name (and the
test's captured output) and exits non-zero, e.g.:

```
 TERMINATING [>120.000s] (───) hang-fixture sleeping_hang
     TIMEOUT [ 120.004s] (2/2) hang-fixture sleeping_hang
     Summary [ 120.005s] 2 tests run: 1 passed, 1 timed out, 0 skipped
error: test run failed
```

Set `RUST_TEST_SLOW_TERMINATE=0` for the previous behaviour (nextest's own defaults, which
do not terminate an unbounded test — measured still running at 150 s). The recorded run ID
and timings are unchanged otherwise; the flags live only in the printed `$ cargo …` line.

#### `cargo test` path

The stall watchdog is on by default here because this is the path the 27-minute libtest
hang appeared on; set `RUST_TEST_STALL_WATCHDOG=0` for the old direct `cargo test`
behaviour. `--watchdog` forces this path (and the watchdog) even when nextest is
installed, which is only useful when debugging the runner itself:

```bash
node scripts/run-rust-tests.mjs -p future-agent --lib --watchdog
node scripts/run-rust-tests.mjs -p future-agent --lib --watchdog \
  --watchdog-stall 120 --watchdog-capture 5 --watchdog-dir /tmp/agent-stacks
```

- **Flags.** `--watchdog-stall <seconds>` is the quiet window (default 120),
  `--watchdog-capture <seconds>` how long `sample` observes (default 5), and
  `--watchdog-dir <dir>` where stacks are written (default `target/test-watchdog/`). All
  other arguments go to cargo unchanged; nothing after `--` is inspected, because that
  belongs to libtest.
- **It only observes.** Test selection, `--test-threads` and results are untouched. On a
  green run it prints nothing, and the test output is forwarded byte for byte (libtest
  auto-colour is off because its stdout is now a pipe; pass `-- --color always` if you
  want colour on a terminal).
- **What counts as a stall.** It arms on `running N tests` and triggers after the stall
  window passes with no completed `test … ... ok/FAILED` line, so compile time never counts.
  A single slow test that still lets others finish does not trigger it; a suite-wide stop
  does. Raise the window if your machine legitimately has tests slower than it.
- **What it prints** (stderr, so stdout stays the test output): the stall duration, the last
  completed test, the tests in flight when the stack was taken, and the stack file path.
  It then stops the run and exits `124` — the `timeout` convention, so a stall cannot be
  mistaken for a test failure.
- **Capture.** macOS: `sample <pid> <seconds>`. Linux: `eu-stack -p <pid>`, falling back to
  `gdb -p <pid> -batch -ex "thread apply all bt"`. Elsewhere it says the platform is not
  supported. A failed capture prints its reason and still exits non-zero; the watchdog
  never fails silently.
- **Reading the stack.** Files are `target/test-watchdog/agent-test-stall-<timestamp>.log`
  (gitignored with `target/`). The `Thread_…` lines name each test thread after its test —
  the parked one is the thread that has no matching completion line, and its frames show
  the wait it is stuck in.
- **Tests.** `node --test scripts/tests/test-rust-test-watchdog.mjs` — fake nextest/cargo
  binaries and a fake child that parks: the nextest wiring, the environment switches, and
  the stall report (runs in ~7 s).


## build/

Desktop packaging scripts that mirror the CI pipelines.

- `build-desktop-linux.sh` — builds the Linux `.deb` and portable tarball and copies them to `--out-dir`.
- `build-desktop-macos.sh` — builds the macOS DMG, auto-signing when a unique Developer ID
  Application identity is available, with Apple notarization options.
- `build-desktop-windows-installer.ps1` — builds the NSIS installer through `tauri build`,
  optionally Authenticode-signing via `../release/sign-file.ps1`.
- `build-desktop-windows-portable.ps1` — builds the portable Windows zip with Desktop and its matching CLI tools.

`make package-desktop` reuses these platform scripts. Final packages default to
the repository root; override it with `--out-dir` (macOS/Linux) or `-OutDir` (Windows).
Names include the artifact version and architecture. Unsigned macOS/Windows
packages use `-unsigned`; signed packages have no suffix. See the
[build guide](../docs/guide/build-and-install.md#distribution-filenames) for the full
list and the distinction from raw Tauri bundles. `version.mjs --artifact-version`
prints only the artifact version; `--json` returns display, artifact and bundle versions.

## dev/

Local development sessions. Desktop starts its embedded Agent by default;
`FUTURE_DESKTOP_AGENT_MODE=external` only attaches to a separately started service.

- `start-desktop-linux.sh` — Linux Tauri desktop dev session with the embedded Agent.
- `start-desktop-macos.sh` — macOS equivalent of the above.
- `start-desktop-common.sh` — shared macOS/Linux implementation, owned dev process group and CLI staging.
- `start-desktop-rust-cache.mjs` — shared Cargo compiler-metadata recovery: archives cached failed sccache probes so Cargo can retry, preserving the wrapper and compiled caches.
- `start-desktop-windows.bat` / `start-desktop-windows.ps1` — Windows wrapper and implementation.
- `start-mobile-android.sh` — Expo/Android dev session (SDK checks, prebuild, Gradle or Metro).
- `start-mobile-ios.sh` — Expo/iOS dev session (CocoaPods, prebuild, Xcode build or Metro).
- `lab-guard.sh` — runs an Agent experiment only if its `FUTURE_HOME` provably cannot reach
  the real `~/.future`: the value must be set, absolute, symlink-resolved and under
  `/tmp`, `$TMPDIR` or `/private/var/folders`. It also owns cleanup (`pids`/`kill`), which
  signals only pids whose provenance names the lab root and that hold nothing under the
  real data root. Tests: `lab-guard.test.sh`. Never on a product entry point's path.

See the [Desktop Agent guide](../docs/guide/desktop-agent.md) for options, exit semantics and recovery. DRY_RUN=1 launches no processes; RUN_CHECKS=1 performs static checks only. Occupied dev ports fail without switching; relative Cargo output paths resolve against the repository root.

## release/

Release installers, signing and upload helpers.

- `install.sh` / `install.ps1` — one-line installers served from the download host;
  auto-detect the OS, verify the SHA-256 and install the release.
- `install-future-goal.sh` — installs the `future-goal` CLI into `~/.local/bin` and the
  loop skill into the agent skills directory.
- `sign-file.ps1` — Authenticode signing callback used as the Tauri `signCommand`.
- `setup-ossutil.sh` — installs Aliyun ossutil v2 and derives `OSS_REGION` for CI uploads.
- `lib/windows-signing.ps1` — shared signing helpers dot-sourced by the scripts above.

## measure/

Coverage, profiling and performance measurement tooling.

- `coverage.sh` — workspace test coverage via `cargo llvm-cov`; `--check` enforces the ratchet.
- `coverage_ratchet.py` — aggregates llvm-cov JSON exports into per-crate floors (`emit`)
  and enforces them (`check`).
- `coverage-baseline.json` — per-crate line-coverage floors; edit only through the approved flow.
- `chan-cov.sh` — per-line coverage for the `future-channel` crate plus a missed-lines report.
- `chan-missed.py` — prints uncovered channels lines, grouped by file.
- `show-lines.py` — prints source lines by number with context.
- `agent-profile-bench.sh` / `agent-profile-bench.ps1` — sample the agent under load and
  write a flamegraph SVG.
- `profile-isolated.py` — runs a profiling command under a disposable user home so the live
  agent is never disturbed.
- `profile-quick.ps1` — quick Windows agent profiling entry (used by `make profile-quick`).
- `measure-live-lane.py` — real-traffic lane measurement driven against the desktop publisher.
- `measure-lean-history.py` — measures the lean history page (reasoning bodies, tool output,
  unused call arguments) against real sessions, replayed through the shipping Rust trim.
  `--pages N` measures the actual backward pages of N user exchanges the phone reads,
  newest first, instead of whole sessions.
- `audit-lean-page.py` — audits one real page's trim shape (which argument keys a shell row
  keeps versus loses, and that `toolCallId`/`runId` survive for the on-open fetch).
- `measure-mobile-performance.mjs` — builds an offline browser A/B probe (baseline ref vs working tree).
- `measure-mobile-performance.ts` — probe entry that imports the production mobile sync code.
- `serve-mobile-performance.py` — read-only loopback playback server for the probe.
- `measure-sync-browser.py` — isolated launcher: SQLite snapshot copy, isolated agent, loopback probe.
- `measure-sync-browser.html` — metrics-only browser shell for the sync probe.
- `measure-sync-browser.ts` — browser entry importing production Mobile sync/projection code.
- `measure-sync-snapshot.ts` — A/B entry: legacy raw replay vs snapshot bootstrap.
- `measure-sync-warm.ts` — historical trace playback entry for warm-sync measurements.

### `mutation/`

Mutation-testing evidence for the coverage campaign (see `mutation/README.md`):
`cargo-mutants` runner `.cmd` scripts, the analysis helpers that turn a run's raw
output into the attributed evidence files kept beside them, the `summary.json`
roll-up, and `policy-defaults-finding.md` (the one prose finding).

## docs/

Scripts that generate or verify the documentation itself.

- `check-docs.py` — structural documentation check: placement, bilingual pairing,
  index parity, local links, wiki targets, script paths and fences.
- `check-channel-matrix.py` — verifies the provider matrix document against the provider registry.
- `generate_models.py` — fetches the model catalogs and regenerates the built-in model list
  and the wiki model pages.

## tests/

Offline regression tests and native acceptance scripts (not run by CI by default).

- `test-android-config.py` — exercises `../dev/start-mobile-android.sh` host/arch selection with fake tools.
- `test-check-docs.py` — offline regression tests for `../docs/check-docs.py`.
- `test-generate-models.py` — offline regression tests for the catalog generator.
- `test-install.ps1` — mocks the download boundary of `../release/install.ps1`; never installs.
- `test-install.py` — offline tests for `../release/install.sh` version/asset resolution.
- `test-linux-sandbox-real-machine.sh` — Linux bubblewrap sandbox acceptance on a real machine.
- `test-mobile-ios-project.cjs` — verifies the generated Xcode project/entitlement wiring after prebuild.
- `test-mobile-ios-share.py` — runs the real Swift share inbox tests.
- `test-mobile-share-io.py` — Android share staging IO tests without an SDK or emulator.
- `test-profile-isolated.py` — subprocess tests for `../measure/profile-isolated.py`.
- `test-rust-test-watchdog.mjs` — regression tests for `../test-watchdog.mjs` and the
  runner's hang protection: the nextest slow-test wiring and its environment switch, plus a
  parked fake child that must be caught with a stack (or a stated failure), stall duration
  and exit 124. `node --test scripts/tests/test-rust-test-watchdog.mjs`.
- `test-windows-installer-preflight.ps1` — NSIS installer lifecycle acceptance using the fixtures below.
- `test-windows-sandbox.ps1` — Windows native sandbox acceptance (invoked manually, not by CI).
- `test-windows-sandbox-lifecycle.ps1` — sandbox lifecycle acceptance actions
  (Snapshot / ExpectEmbedded / SeedCleanupFixture / ExpectStopped). Assertions
  require `-InstallDirectory`; verify embedded host ownership, lock and real CLI RPC.
- `test-windows-lifecycle-assertions.ps1` — offline regressions for lifecycle
  assertions; imports only pure functions, without inspecting or modifying live state.
- `test-windows-update-launcher.ps1` — offline update observer/recovery fixtures,
  invoked by the installer preflight suite with its compiled fixture executable.
- `test_s2_compaction.py` — local S2-compaction smoke against a built `future` binary.
- `validate-ios-share-profiles.py` — fails before archiving when the host/extension
  provisioning profiles lack shared entitlements.
- `test_ios_share_profiles.py` — offline unit tests for `validate-ios-share-profiles.py`.
- `windows-installer-fixture.cs` / `windows-installer-preflight.nsi` — fixtures consumed by
  `test-windows-installer-preflight.ps1`.

## ci/

CI helper scripts (invoked from the workflow files).

- `check-embedded-agent.py` — native launcher dry-runs, CLI discovery, RPC/service and shared-host
  lifecycle, plus separate GUI state/provider-RPC/Ready/Exit and real headless process gates on Linux,
  Windows and macOS; uploads logs and a JSON summary through CI. Zero matched tests fail.
- `check-packaged-entrypoints.py` — extracts actual deb/NSIS, portable and CLI
  archives, probes isolated early entry points and exact CLI versions, and verifies
  packaged Linux static binaries in the old-glibc headless check; keeps JSON/log evidence.
- `headless-measurement.py` and `headless-linker-probe.py` — optional Linux CI-only paired observations against baseline `904eab2b`: empty-target and warm CLI/GUI builds, direct linker intervals, real Store test sample, raw sizes and isolated startup samples. Dispatch CI with scope `headless-measurement`; optionally pin `measurement_candidate` to a full SHA. No packaging/signing/install. Raw logs/report state order/cache limitations; unexecuted tooling establishes no speedup.
- `check-headless-linux.sh` — verifies the release binary is statically linked, then
  starts it in a clean, networkless Linux image with an old glibc (the portable-bundle baseline).
- `install-apt-packages.sh` — installs CI-only Ubuntu packages with a fast failover from
  the Azure runner mirror to Ubuntu's public archive.

## screenshots/

Headless-Chrome screenshot/video capture tooling for documentation
(see `docs/guide/screenshots.md`).

## skill_reco/

Skill-recommendation benchmark harness (bench scripts, datasets and a local UI).

## compaction_experiment/

Closed-book/open-book compaction experiments (see `docs/internals/compaction/`).
