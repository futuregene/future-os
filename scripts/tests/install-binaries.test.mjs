// Regression tests for scripts/install/install-binaries.mjs — the Windows
// install path that replaces future.exe + futureos.exe without a half-upgrade.
//
// Run with `node --test scripts/tests/install-binaries.test.mjs`. The fake fs
// models Windows: overwriting a running executable (busy path) throws EBUSY
// with errno -4082, while renaming it is allowed and the running image stays
// busy under its new name.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { runCli } from '../install/install-binaries.mjs';

const SCRIPT = resolve(dirname(fileURLToPath(import.meta.url)), '../install/install-binaries.mjs');

function osError(code, errno, syscall) {
  return Object.assign(new Error(`${code}: resource busy or locked, ${syscall}`), { code, errno, syscall });
}

function makeFakeFs({ files = {}, busy = [], copyHook, renameHook, rmHook } = {}) {
  const state = new Map(Object.entries(files));
  const locked = new Set(busy);
  let copyCalls = 0;
  let renameCalls = 0;
  let rmCalls = 0;
  const fs = {
    mkdirSync() {},
    existsSync(file) {
      return state.has(file);
    },
    copyFileSync(src, dest) {
      copyCalls += 1;
      const err = copyHook?.({ src, dest, call: copyCalls, state, locked });
      if (err) throw err;
      if (!state.has(src)) {
        throw Object.assign(new Error(`ENOENT: no such file or directory, copyfile '${src}'`), { code: 'ENOENT' });
      }
      if (state.has(dest) && locked.has(dest)) {
        throw osError('EBUSY', -4082, `copyfile '${src}' -> '${dest}'`);
      }
      state.set(dest, state.get(src));
    },
    renameSync(from, to) {
      renameCalls += 1;
      const err = renameHook?.({ from, to, call: renameCalls, state, locked });
      if (err) throw err;
      if (!state.has(from)) {
        throw Object.assign(new Error(`ENOENT: no such file or directory, rename '${from}'`), { code: 'ENOENT' });
      }
      if (state.has(to)) throw osError('EPERM', -4048, `rename '${from}' -> '${to}'`);
      state.set(to, state.get(from));
      state.delete(from);
      // A running image keeps its handle across the rename.
      if (locked.has(from)) {
        locked.delete(from);
        locked.add(to);
      }
    },
    rmSync(target, options = {}) {
      rmCalls += 1;
      const err = rmHook?.({ target, options, call: rmCalls, state, locked });
      if (err) throw err;
      if (!state.has(target)) {
        if (options.force) return;
        throw Object.assign(new Error(`ENOENT: no such file or directory, unlink '${target}'`), { code: 'ENOENT' });
      }
      if (locked.has(target)) throw osError('EBUSY', -4082, `unlink '${target}'`);
      state.delete(target);
    },
  };
  return { fs, state, locked };
}

function fixture({ busy = [], copyHook, renameHook, rmHook } = {}) {
  const src = 'target/local';
  const dest = '/home/user/.future/bin';
  const fake = makeFakeFs({
    files: {
      [`${src}/future.exe`]: 'new-future',
      [`${src}/futureos.exe`]: 'new-futureos',
      [`${dest}/future.exe`]: 'old-future',
      [`${dest}/futureos.exe`]: 'old-futureos',
    },
    busy,
    copyHook,
    renameHook,
    rmHook,
  });
  let stdout = '';
  let stderr = '';
  const run = overrides => runCli([src, dest, 'future', 'futureos'], {
    fs: fake.fs,
    sleep: () => {},
    stdout: { write: text => { stdout += text; } },
    stderr: { write: text => { stderr += text; } },
    ...overrides,
  });
  return { fake, src, dest, run, output: () => ({ stdout, stderr }) };
}

const destFiles = (fake, dest) => [...fake.state.keys()].filter(key => key.startsWith(`${dest}/`));
const backups = (fake, dest) => destFiles(fake, dest).filter(name => name.includes('.old'));

test('revert path: second copy EBUSY restores the first file and exits non-zero', () => {
  const { fake, dest, run, output } = fixture({
    copyHook: ({ dest: target }) => (
      target.endsWith('futureos.exe') ? osError('EBUSY', -4082, `copyfile 'target/local/futureos.exe' -> '${target}'`) : null
    ),
  });
  const code = run();
  assert.notEqual(code, 0, 'failed install must exit non-zero');
  assert.equal(fake.state.get(`${dest}/future.exe`), 'old-future', 'first file must be rolled back to old content');
  assert.equal(fake.state.get(`${dest}/futureos.exe`), 'old-futureos', 'second file keeps old content');
  assert.deepEqual(backups(fake, dest), [], 'no backup left behind after a clean rollback');
  const { stderr, stdout } = output();
  assert.match(stderr, /futureos\.exe/, 'names the file that failed');
  assert.match(stderr, /EBUSY/, 'names the error code');
  assert.match(stderr, /restored previous binaries: .*future\.exe/, 'says what was restored');
  assert.doesNotMatch(stdout, /installed future\.exe/, 'must not claim the first file was installed');
});

test('rename yield: busy running targets are replaced with new content', () => {
  const { fake, dest, run, output } = fixture({
    busy: [`/home/user/.future/bin/future.exe`, `/home/user/.future/bin/futureos.exe`],
  });
  const code = run();
  assert.equal(code, 0, output().stderr);
  assert.equal(fake.state.get(`${dest}/future.exe`), 'new-future');
  assert.equal(fake.state.get(`${dest}/futureos.exe`), 'new-futureos');
  assert.match(output().stdout, /installed .*future\.exe/);
  assert.match(output().stdout, /installed .*futureos\.exe/);
  // The renamed running images are still busy, so their removal is best-effort.
  assert.ok(backups(fake, dest).length >= 1, 'old running images stay at .old for a later cleanup');
});

test('a held .old backup from a running old image does not block the next install', () => {
  const { fake, src, dest, run } = fixture({
    busy: [`/home/user/.future/bin/future.exe`, `/home/user/.future/bin/futureos.exe`],
  });
  assert.equal(run(), 0);
  fake.state.set(`${src}/future.exe`, 'newer-future');
  fake.state.set(`${src}/futureos.exe`, 'newer-futureos');
  const code = run();
  assert.equal(code, 0);
  assert.equal(fake.state.get(`${dest}/future.exe`), 'newer-future');
  assert.equal(fake.state.get(`${dest}/futureos.exe`), 'newer-futureos');
});

test('transient EBUSY on copy is retried until it succeeds', () => {
  let failuresLeft = 2;
  const sleeps = [];
  const { fake, dest, run } = fixture({
    copyHook: ({ dest: target }) => {
      if (target.endsWith('futureos.exe') && failuresLeft > 0) {
        failuresLeft -= 1;
        return osError('EBUSY', -4082, `copyfile -> '${target}'`);
      }
      return null;
    },
  });
  const code = run({ sleep: ms => sleeps.push(ms), retryDelayMs: 25 });
  assert.equal(code, 0);
  assert.equal(fake.state.get(`${dest}/future.exe`), 'new-future');
  assert.equal(fake.state.get(`${dest}/futureos.exe`), 'new-futureos');
  assert.deepEqual(sleeps, [25, 25], 'two retry pauses before the third attempt succeeded');
});

test('rollback failure reports the kept backup and how to restore it manually', () => {
  const { fake, dest, run, output } = fixture({
    copyHook: ({ dest: target }) => (
      target.endsWith('futureos.exe') ? osError('EBUSY', -4082, `copyfile -> '${target}'`) : null
    ),
    renameHook: ({ from, to }) => (
      from.endsWith('future.exe.old') && to.endsWith('future.exe')
        ? osError('EPERM', -4048, `rename '${from}' -> '${to}'`)
        : null
    ),
  });
  const code = run();
  assert.notEqual(code, 0);
  const backup = `${dest}/future.exe.old`;
  assert.equal(fake.state.get(backup), 'old-future', 'old binary stays in its backup');
  assert.match(output().stderr, /could not restore/);
  assert.ok(output().stderr.includes(backup), 'names the backup path');
  assert.match(output().stderr, /move ".*future\.exe\.old" ".*future\.exe"/, 'prints a manual restore command');
});

test('CLI process exits non-zero and rolls back when a source is missing', () => {
  const dir = mkdtempSync(join(tmpdir(), 'future-install-binaries-'));
  try {
    const src = join(dir, 'target', 'local');
    const dest = join(dir, 'bin');
    rmSync(src, { recursive: true, force: true });
    rmSync(dest, { recursive: true, force: true });
    mkdirSync(src, { recursive: true });
    mkdirSync(dest, { recursive: true });
    writeFileSync(join(src, 'future.exe'), 'new-future');
    writeFileSync(join(dest, 'future.exe'), 'old-future');
    writeFileSync(join(dest, 'futureos.exe'), 'old-futureos');
    const result = spawnSync(process.execPath, [SCRIPT, src, dest, 'future', 'futureos'], { encoding: 'utf8' });
    assert.notEqual(result.status, 0, 'missing futureos.exe must fail the install');
    assert.equal(readFileSync(join(dest, 'future.exe'), 'utf8'), 'old-future', 'installed future.exe is rolled back');
    assert.match(result.stderr, /futureos\.exe/);
    assert.match(result.stderr, /ENOENT/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
