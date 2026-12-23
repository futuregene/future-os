import assert from 'node:assert/strict';
import test from 'node:test';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { timedCommand } from '../ci/timed-command.mjs';
import { affected, catalog, manualPlan, rustTestGroups, AGENT_TEST_SHARDS, shardedTestGroups } from '../ci/affected.mjs';
import { checkResult, GROUPS, requiredGroups, runJobs } from '../ci/ci-result.mjs';

// Exercise the real manifests so newly introduced path dependencies participate.
const projects = catalog();
const plan = (...files) => affected(files, projects);
const rust = result => result.rust.flatMap(group => group.packages);
const ts = result => result.typescript.map(pkg => pkg.name);

test('manual selection keeps exact Cargo/npm projects and existing runner groups', () => {
  const result = manualPlan('future-host, future-tui,future-cli,future-host,@future-os/markdown', projects);
  assert.deepEqual(new Set(rust(result)), new Set(['future-host', 'future-tui', 'future-cli']));
  assert.deepEqual(result.rust.map(row => row.name).sort(), ['host', 'tui-cli']);
  assert.deepEqual(ts(result), ['@future-os/markdown']);
  assert.equal(result.android || result.ios, false);
  assert.ok(!rust(result).includes('futureos'), 'manual selection does not expand to consumers');
});

test('empty manual selection is full and native projects are explicit', () => {
  assert.deepEqual(manualPlan('  ', projects), affected([], projects, true));
  const mobile = manualPlan('@future-os/mobile', projects);
  assert.equal(mobile.android || mobile.ios, false);
  const native = manualPlan('android,ios', projects);
  assert.equal(native.android && native.ios, true);
  assert.deepEqual(rust(native), []);
  assert.deepEqual(ts(native), []);
});

test('invalid manual selections fail rather than silently selecting nothing', () => {
  for (const selection of ['future-hots', 'future-host,', 'future-host,,future-cli', 'future-remote-interop']) {
    assert.throws(() => manualPlan(selection, projects), /Unknown manual CI project/);
  }
});

test('RPC reaches its transitive Rust consumers, including Desktop', () => {
  const result = plan('packages/rpc/src/lib.rs');
  for (const name of ['future-rpc', 'future-agent', 'future-host', 'future-cli', 'futureos']) {
    assert.ok(rust(result).includes(name), name);
  }
  assert.deepEqual(ts(result), []);
});

test('JSON preview reaches Desktop and Mobile and both native builds', () => {
  const result = plan('packages/json-preview/src/index.ts');
  assert.deepEqual(new Set(ts(result)), new Set(['@future-os/json-preview', '@futureos/desktop', '@future-os/mobile']));
  assert.ok(result.android && result.ios);
  assert.deepEqual(rust(result), []);
});

test('mixed-language packages select only the changed implementation language', () => {
  const rustPlan = plan('packages/remote-crypto/src/lib.rs');
  assert.ok(rust(rustPlan).includes('futureos'));
  assert.deepEqual(ts(rustPlan), []);
  const tsPlan = plan('packages/remote-crypto/src/index.ts');
  assert.deepEqual(rust(tsPlan), []);
  assert.ok(ts(tsPlan).includes('@future-os/mobile'));
});

test('shared contract inputs select both languages but interop stays opt-in', () => {
  const result = plan('packages/remote-protocol/command.schema.json');
  assert.ok(rust(result).includes('future-remote-protocol'));
  assert.ok(ts(result).includes('@future-os/remote-protocol'));
  assert.ok(!rust(result).includes('future-remote-interop'));
  assert.ok(!ts(result).includes('@future-os/remote-interop'));
});

test('test-only edits select their owners without rebuilding applications', () => {
  const result = plan('packages/remote-client/src/shared_credentials_tests.rs', 'packages/remote-client/tests/client.test.ts');
  assert.deepEqual(rust(result), ['future-remote-client']);
  assert.deepEqual(ts(result), ['@future-os/remote-client']);
  assert.equal(result.android || result.ios, false);
  assert.deepEqual(rust(plan('agent/src/tests.rs')), ['future-agent']);
});

test('native implementations are scoped to the relevant platform', () => {
  for (const file of ['mobile/android/app/build.gradle', 'mobile/modules/future-share-intent/android/src/main/Test.kt']) {
    const result = plan(file);
    assert.equal(result.android, true);
    assert.equal(result.ios, false);
    assert.deepEqual(ts(result), []);
  }
  for (const file of ['mobile/ios/App.swift', 'mobile/modules/future-share-intent/ios-tests/ShareInboxTests.swift',
    'mobile/modules/future-share-intent/extension/ShareViewController.swift', 'mobile/plugins/withIosShareExtension.js']) {
    const result = plan(file);
    assert.equal(result.ios, true);
    assert.equal(result.android, false);
  }
});

test('Desktop backend does not select its enclosing TS app', () => {
  const result = plan('desktop/src-tauri/src/lib.rs');
  assert.deepEqual(rust(result), ['futureos']);
  assert.deepEqual(ts(result), []);
  assert.equal(result.android || result.ios, false);
});

test('language-specific lockfiles expand only the corresponding graph', () => {
  assert.deepEqual(ts(plan('Cargo.lock')), []);
  const result = plan('package-lock.json');
  assert.deepEqual(rust(result), []);
  assert.ok(result.android && result.ios);
});

test('new dependency edges come from the project graph rather than path allowlists', () => {
  const graph = { ...projects, rust: [...projects.rust,
    { name: 'future-extra', directory: 'extra', dependencies: ['future-app-settings'] }] };
  assert.ok(rust(affected(['packages/app-settings/src/lib.rs'], graph)).includes('future-extra'));
});

test('deleted package inputs cannot disappear from the execution plan', () => {
  const result = plan('packages/deleted-library/package.json');
  assert.equal(ts(result).length, projects.typescript.length - 1);
  assert.ok(result.android && result.ios);
  assert.deepEqual(rust(result), []);
});

test('specialty tooling and docs do not schedule regular suites', () => {
  const result = plan('.github/workflows/misc.yml', 'scripts/ci/remote-checks.mjs',
    'scripts/ci/host-boundaries.py', 'tests/remote-interop/src/lib.rs', 'README.md');
  assert.deepEqual(rust(result), []);
  assert.deepEqual(ts(result), []);
  assert.equal(result.android || result.ios, false);
});

test('manual and planner changes select every regular project, excluding interop', () => {
  for (const result of [affected([], projects, true), plan('scripts/ci/affected.mjs'),
    plan('.github/workflows/typescript-ci.yml'), plan('scripts/ci/job-timings.mjs'),
    plan('scripts/ci/timed-command.mjs')]) {
    assert.equal(rust(result).length, projects.rust.length - 1);
    assert.equal(ts(result).length, projects.typescript.length - 1);
    assert.ok(result.android && result.ios);
  }
});

test('invalid changed-file input fails planning', () => {
  for (const files of [{}, [3], ['../escape'], ['a\nb'], ['/absolute']]) {
    assert.throws(() => affected(files, projects));
  }
});

// The gate decides one verdict per planned caller group from that group's own
// jobs, judging each row's newest completed attempt. Cases marked ①-④ are the
// regression that kept a fully green PR permanently red after a rerun or a
// close/reopen.
const OUTPUTS = {
  rust: JSON.stringify([{ name: 'libraries' }]),
  rust_tests: JSON.stringify([{ name: 'libraries' }]),
  typescript: JSON.stringify([{ name: '@future-os/mobile' }]),
  android: 'true',
  ios: 'false',
};
const needsWith = outputs => ({ affected: { result: 'success', outputs } });
const SUBJECT_GROUP = 'Rust Linux test';
const SUBJECT = `${SUBJECT_GROUP} / host-core`;
const passingJobs = () => requiredGroups(OUTPUTS).map((group, index) => ({
  id: index + 1,
  // A native suite is its own job; a reusable workflow row carries the caller prefix.
  name: group.prefix === SUBJECT_GROUP ? SUBJECT
    : group.need === 'android' || group.need === 'ios' ? group.prefix : `${group.prefix} / row`,
  conclusion: 'success',
  attempt: 1,
}));
// Everything else passes in the final attempt; only SUBJECT carries the case's
// attempt history, oldest attempt first.
const withHistory = history => [
  ...passingJobs().filter(job => job.name !== SUBJECT),
  ...history.map(([conclusion, attempt]) => ({ id: attempt, name: SUBJECT, conclusion, attempt })),
];
const escape = text => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

test('gate requires exactly the caller groups the planner selects', () => {
  assert.deepEqual(requiredGroups(OUTPUTS).map(group => group.prefix), [
    'Rust Linux test', 'Rust Windows test', 'Rust macOS test', 'Rust check',
    'TypeScript test', 'TypeScript check', 'Android test',
  ]);
  const nothing = { rust: '[]', rust_tests: '[]', typescript: '[]', android: 'false', ios: 'false' };
  assert.deepEqual(requiredGroups(nothing), []);
  assert.deepEqual(requiredGroups({ ...OUTPUTS, ios: 'true' }).map(group => group.key).at(-1), 'ios-test');
});

const gateCases = [
  // ① A rerun leaves the attempt it replaced behind as `abandoned`.
  { title: 'an abandoned (superseded) attempt yields to the newer passing attempt',
    history: [['abandoned', 1], ['success', 2]], accepted: true },
  // ② Cancelling the whole CI run still fails the gate.
  { title: 'a sole cancelled attempt stays red',
    history: [['cancelled', 1]], accepted: false },
  // ③ A real failure is never exempted.
  { title: 'a failure stays red',
    history: [['failure', 1]], accepted: false },
  { title: 'a timed out attempt stays red',
    history: [['timed_out', 1]], accepted: false },
  // ④ The same supersession marker that shows up as `cancelled`.
  { title: 'a cancelled (superseded) attempt yields to the newer passing attempt',
    history: [['cancelled', 1], ['success', 2]], accepted: true },
  { title: 'a newer failure is not hidden by an older success',
    history: [['success', 1], ['failure', 2]], accepted: false },
  { title: 'an unfinished newer attempt does not paper over a failure',
    history: [['failure', 1], [null, 2]], accepted: false },
  { title: 'a planned group that ran no rows and has no caller result is red',
    history: [], accepted: false },
];

for (const { title, history, accepted } of gateCases) {
  test(`gate: ${title}`, () => {
    const jobs = withHistory(history);
    const run = () => checkResult({ needs: needsWith(OUTPUTS), jobs });
    if (accepted) assert.doesNotThrow(run);
    else assert.throws(run, new RegExp(`${escape(SUBJECT)}: (?!success)|missing`));
  });
}

test('gate judges every planned group, not just the one under test', () => {  for (const group of requiredGroups(OUTPUTS)) {
    const jobs = passingJobs().map(job => (job.name.startsWith(group.prefix)
      ? { ...job, conclusion: 'failure' } : job));
    assert.throws(() => checkResult({ needs: needsWith(OUTPUTS), jobs }), new RegExp(escape(group.prefix)));
  }
});

test('gate falls back to the caller result only when the run lists no row of a group', () => {
  const jobs = passingJobs().filter(job => !job.name.startsWith(SUBJECT_GROUP));
  const withCaller = result => ({ ...needsWith(OUTPUTS), 'rust-linux-test': { result } });
  assert.doesNotThrow(() => checkResult({ needs: withCaller('success'), jobs }));
  for (const result of ['abandoned', 'cancelled', 'failure', 'skipped', undefined]) {
    assert.throws(() => checkResult({ needs: withCaller(result), jobs }), /Rust Linux test: /);
  }
});

test('gate accepts a plan that requires nothing and ignores unrelated jobs', () => {  const outputs = { rust: '[]', rust_tests: '[]', typescript: '[]', android: 'false', ios: 'false' };
  assert.doesNotThrow(() => checkResult({ needs: needsWith(outputs), jobs: [] }));
  assert.doesNotThrow(() => checkResult({
    needs: needsWith(outputs),
    jobs: [{ id: 1, name: 'Rust Linux test / tui-cli', conclusion: 'failure', attempt: 1 }],
  }));
});

test('gate rejects a failed planner and malformed planner outputs', () => {
  for (const result of ['failure', 'cancelled', 'skipped', undefined]) {
    assert.throws(() => checkResult({ needs: { affected: { result } }, jobs: passingJobs() }),
      /Affected CI planning failed/);
  }
  for (const [key, value] of [['rust', '{}'], ['typescript', 'null'], ['android', ''], ['ios', null]]) {
    const outputs = { ...OUTPUTS, [key]: value };
    assert.throws(() => checkResult({ needs: needsWith(outputs), jobs: passingJobs() }),
      /Invalid affected CI outputs/);
  }
});

test("gate reads this run's job attempts with the permissions the workflow grants", () => {
  const workflow = readFileSync(new URL('../../.github/workflows/ci.yml', import.meta.url), 'utf8');
  assert.match(workflow, /permissions:[\s\S]*?actions: read/);
  // The jobs API of a public repository is readable anonymously, so the workflow
  // hands the gate the aggregated `needs` and no token; the read itself must not
  // depend on one being added back.
  assert.match(workflow, /ci-result:[\s\S]*?CI_NEEDS: \$\{\{ toJSON\(needs\) \}\}/);
  for (const { prefix } of GROUPS) assert.ok(workflow.includes(`name: ${prefix}`), prefix);
  // The caller fallback reads needs.<key>.result, so the gate must need every group.
  const needsLine = /ci-result:[\s\S]*?needs: \[([^\]]*)\]/.exec(workflow)?.[1] ?? '';
  for (const { key } of GROUPS) assert.ok(needsLine.includes(key), key);
});

// The jobs API is stubbed rather than reached: these tests pin the request shape
// (anonymous vs. signed) and what an unavailable anonymous read degrades to.
const jobsResponse = jobs => ({
  ok: true, status: 200, statusText: 'OK',
  json: async () => ({ total_count: jobs.length, jobs }),
  text: async () => JSON.stringify({ total_count: jobs.length, jobs }),
});
const deniedResponse = status => ({
  ok: false, status,
  statusText: status === 429 ? 'Too Many Requests' : status >= 500 ? 'Bad Gateway' : 'Forbidden',
  text: async () => JSON.stringify({ message: status >= 500 ? 'Server Error' : 'API rate limit exceeded' }),
});
const stubFetch = handler => {
  const calls = [];
  const fetchImpl = async (url, options) => {
    calls.push({ url, headers: options.headers });
    return handler(url);
  };
  fetchImpl.calls = calls;
  return fetchImpl;
};
const apiJobs = () => passingJobs().map(job => ({
  id: job.id, name: job.name, conclusion: job.conclusion, run_attempt: job.attempt,
}));

test("gate reads this run's jobs anonymously and signs the request only when a token exists", async () => {
  const anonymous = stubFetch(() => jobsResponse(apiJobs()));
  const read = await runJobs({ fetch: anonymous, token: '', repository: 'o/r', runId: '42986018813' });
  assert.deepEqual(read, passingJobs());
  assert.equal(anonymous.calls.length, 1);
  assert.match(anonymous.calls[0].url, /\/repos\/o\/r\/actions\/runs\/42986018813\/jobs\?filter=all&per_page=100/);
  assert.equal(anonymous.calls[0].headers.authorization, undefined, 'anonymous request carries no credentials');
  // What the read returned is judged exactly as before.
  assert.doesNotThrow(() => checkResult({ needs: needsWith(OUTPUTS), jobs: read }));
  assert.throws(() => checkResult({
    needs: needsWith(OUTPUTS),
    jobs: read.map(job => (job.name === SUBJECT ? { ...job, conclusion: 'failure' } : job)),
  }), new RegExp(`${escape(SUBJECT)}: failure`));

  const signed = stubFetch(() => jobsResponse(apiJobs()));
  await runJobs({ fetch: signed, token: 'workflow-token', repository: 'o/r', runId: '1' });
  assert.equal(signed.calls[0].headers.authorization, 'Bearer workflow-token');
});

test('gate degrades to the caller results when the anonymous jobs API is unavailable', async () => {
  for (const status of [403, 429, 500, 502, 503, 504]) {
    const lines = [];
    const log = console.log;
    console.log = (...args) => lines.push(args.join(' '));
    let read;
    try {
      read = await runJobs({ fetch: stubFetch(() => deniedResponse(status)), token: '',
        repository: 'o/r', runId: '1', retryDelayMs: 1 });
    } finally {
      console.log = log;
    }
    assert.deepEqual(read, []);
    assert.ok(lines.some(line => line.includes(`anonymous jobs API unavailable (${status})`)),
      lines.join('\n'));
    // No rows means every planned group falls back to its caller result: an
    // all-green run stays green instead of turning red on the API's answer, and a
    // caller that did not succeed is still red.
    const callers = result => ({
      ...needsWith(OUTPUTS),
      ...Object.fromEntries(requiredGroups(OUTPUTS).map(({ key }) => [key, { result }])),
    });
    assert.doesNotThrow(() => checkResult({ needs: callers('success'), jobs: read }));
    assert.throws(() => checkResult({
      needs: { ...callers('success'), 'rust-linux-test': { result: 'failure' } }, jobs: read,
    }), /Rust Linux test: failure/);
  }
  // The same status with a token is a real failure: the fallback covers an
  // anonymous read, never one the workflow authorized.
  await assert.rejects(runJobs({ fetch: stubFetch(() => deniedResponse(403)), token: 'workflow-token',
    repository: 'o/r', runId: '1', retryDelayMs: 1 }), /403/);
  await assert.rejects(runJobs({ fetch: stubFetch(() => deniedResponse(502)), token: 'workflow-token',
    repository: 'o/r', runId: '1', retryDelayMs: 1 }), /502/);
});

test('regular CI contains no specialty commands and has a stable always-run gate', () => {
  const workflow = readFileSync(new URL('../../.github/workflows/ci.yml', import.meta.url), 'utf8');
  for (const command of ['REGENERATE_PROTO', 'remote-checks.mjs', 'host-boundaries.py',
    'check-embedded-agent.py', 'notarize-macos-dmg.test.mjs', 'test-windows-installer-preflight.ps1']) {
    assert.ok(!workflow.includes(command), command);
  }
  assert.match(workflow, /name: CI result/);
  assert.match(workflow, /merge_group:/);
  assert.match(workflow, /ci-result:[\s\S]*if: always\(\)/);
});

test('specialty workflows are manual and expose every migrated suite', () => {
  const workflow = readFileSync(new URL('../../.github/workflows/misc.yml', import.meta.url), 'utf8');
  assert.match(workflow, /workflow_dispatch:/);
  assert.doesNotMatch(workflow, /^  (?:pull_request|push|schedule):/m);
  for (const suite of ['generated', 'remote-interop', 'windows-update', 'macos-notarization',
    'flaky-stress', 'agent-lifecycle', 'remote-compile-measurement', 'headless-measurement', 'full-regression']) {
    assert.ok(workflow.includes(`inputs.suite == '${suite}'`), suite);
  }
});

test('Host tests always expand to exactly remote/core while checks stay crate scoped', () => {
  for (const result of [manualPlan('future-host', projects), plan('host/src/remote_peer/runtime.rs'),
    plan('host/src/store.rs'), plan('host/src/test_support/timing.rs')]) {
    const hostChecks = result.rust.filter(group => group.packages.includes('future-host'));
    assert.deepEqual(hostChecks, [{ name: 'host', packages: ['future-host'], desktop: false }]);
    const tests = rustTestGroups(result.rust).filter(group => group.hostSuite);
    assert.deepEqual(tests.map(group => [group.name, group.hostSuite, group.packages]), [
      ['host-remote', 'remote', ['future-host']], ['host-core', 'core', ['future-host']],
    ]);
    assert.deepEqual(rustTestGroups(result.rust).filter(group => !group.hostSuite),
      result.rust.filter(group => group.name !== 'host'));
  }
});

test('the sharded matrix splits only the agent lane and leaves every other group intact', () => {
  const groups = rustTestGroups(plan('agent/src/main.rs').rust);
  const sharded = shardedTestGroups(plan('agent/src/main.rs').rust);
  // agent is the run's critical path (21.9 of 22.4 min); nothing else is split.
  assert.deepEqual(sharded.filter(group => group.shard).map(group => group.name),
    Array.from({ length: AGENT_TEST_SHARDS }, (_, index) => `agent (${index + 1}/${AGENT_TEST_SHARDS})`));
  assert.deepEqual(sharded.filter(group => group.shard).map(group => group.shard),
    Array.from({ length: AGENT_TEST_SHARDS }, (_, index) => `${index + 1}/${AGENT_TEST_SHARDS}`));
  // Every non-agent group is byte-identical to the unsharded plan, so the shard
  // cannot leak onto Host, the libraries or the checks.
  assert.deepEqual(sharded.filter(group => !group.shard), groups.filter(group => group.name !== 'agent'));
  // Exactly one extra job: peak concurrency already touches the 20-job limit.
  assert.equal(sharded.length, groups.length + AGENT_TEST_SHARDS - 1);
  // Each shard keeps the crate selection of the lane it came from.
  for (const group of sharded.filter(group => group.shard)) {
    assert.deepEqual(group.packages, groups.find(plain => plain.name === 'agent').packages);
  }
});

test('a shard spec is rejected unless it is n/N', () => {
  // rust-checks.mjs throws on anything else, so the planner must not emit one.
  for (const group of shardedTestGroups([{ name: 'agent', packages: ['future-agent'], desktop: false }])) {
    assert.match(group.shard, /^[1-9]\d*\/[1-9]\d*$/);
    const [index, count] = group.shard.split('/');
    assert.ok(Number(index) <= Number(count));
  }
});

test('the apt installer rewrites offline fixtures on Unix hosts', {
  // Windows does not use APT and must not require Bash to run this suite.
  skip: process.platform === 'win32' ? 'APT self-test requires a Unix host' : false,
}, () => {
  // GitHub's Ubuntu images name no hostname in their apt sources: the sources
  // defer to /etc/apt/apt-mirrors.txt, so a rewrite that only edits the sources
  // silently leaves the endpoint in place. The self-test pins that down.
  const script = fileURLToPath(new URL('../ci/install-apt-packages.sh', import.meta.url));
  const output = execFileSync('bash', [script, '--self-test'],
    { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
  assert.match(output, /self-test: ok/);
});

test('timing capture retains command failures and does not invent durations from test output', async () => {
  const previous = process.env.RUNNER_TEMP;
  const directory = mkdtempSync(join(tmpdir(), 'future-ci-timing-'));
  process.env.RUNNER_TEMP = directory;
  try {
    const result = await timedCommand(process.execPath, ['-e',
      'console.log("test result: FAILED. 0 passed; 1 failed; finished in 0.25s"); process.exitCode = 7;']);
    assert.equal(result.status, 7);
    assert.equal(result.signal, null);
    const rows = readFileSync(join(directory, 'ci-timings', 'commands.jsonl'), 'utf8')
      .trim().split('\n').map(JSON.parse);
    const command = rows.find(row => row.kind === 'command');
    assert.equal(command.status, 7);
    assert.ok(Number.isFinite(command.wall_seconds) && command.wall_seconds >= 0);
    assert.equal(rows.filter(row => row.kind === 'native_summary').length, 1);
    assert.match(rows.find(row => row.kind === 'native_summary').line, /finished in 0\.25s/);
    await assert.rejects(timedCommand(join(directory, 'missing-command'), []), { code: 'ENOENT' });
  } finally {
    if (previous === undefined) delete process.env.RUNNER_TEMP;
    else process.env.RUNNER_TEMP = previous;
    rmSync(directory, { recursive: true, force: true });
  }
});
