#!/usr/bin/env node
// Install built Windows binaries into PREFIX without leaving a half-upgraded
// pair behind.
//
// Windows refuses to overwrite an executable that is still running with EBUSY.
// The old `copyFileSync` loop copied `future.exe` and then failed on a running
// `futureos.exe`, leaving a new CLI next to an old Desktop. Windows does allow
// renaming a running executable, so each existing binary is first moved aside
// to `<dest>.old`, then the new file is copied into place. If any copy fails,
// every binary already replaced is restored from its backup and the command
// exits non-zero naming the file that failed and what was restored (or which
// backup to rename back by hand). Transient EBUSY/EPERM/EACCES from a
// just-exiting process or an antivirus scan is retried briefly.
//
// Usage: node scripts/install/install-binaries.mjs <srcDir> <destDir> <name>...
//   Names are binary stems (`future`, `futureos`); `.exe` is appended.
//
// Tests: node --test scripts/tests/install-binaries.test.mjs
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const RETRYABLE = new Set(['EBUSY', 'EPERM', 'EACCES']);
const DEFAULT_ATTEMPTS = 5;
const DEFAULT_RETRY_DELAY_MS = 100;

// Synchronous sleep so the CLI stays a plain script; Atomics.wait blocks only
// this short retry pause instead of spinning.
export function defaultSleep(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

function withRetry(operation, { attempts, retryDelayMs, sleep }) {
  let lastError;
  for (let attempt = 1; attempt <= attempts; attempt++) {
    try {
      return operation();
    } catch (err) {
      lastError = err;
      if (!RETRYABLE.has(err?.code) || attempt === attempts) throw err;
      sleep(retryDelayMs);
    }
  }
  throw lastError;
}

function backupPathFor(fs, dest) {
  let backup = `${dest}.old`;
  try {
    fs.rmSync(backup, { force: true });
  } catch {
    // A previous run's old image may still be running; use a unique name below.
  }
  if (!fs.existsSync(backup)) return backup;
  let counter = Date.now();
  backup = `${dest}.old-${counter}`;
  while (fs.existsSync(backup)) backup = `${dest}.old-${++counter}`;
  return backup;
}

// Move an existing destination aside so a running/locked image cannot block
// the replacement. Returns null when the destination did not exist yet.
function moveAside(fs, dest, retry) {
  if (!fs.existsSync(dest)) return null;
  const backup = backupPathFor(fs, dest);
  withRetry(() => fs.renameSync(dest, backup), retry);
  return backup;
}

// Undo every target that was touched, in reverse order. A target whose copy
// had not started because its own move-aside threw is left untouched.
function rollback(targets, fs, retry) {
  const report = { restored: [], unresolved: [] };
  for (const target of [...targets].reverse()) {
    if (!target.moved) continue;
    let removeError = null;
    try {
      if (fs.existsSync(target.dest)) fs.rmSync(target.dest, { force: true });
    } catch (err) {
      removeError = err;
    }
    if (!target.backup) continue;
    try {
      withRetry(() => fs.renameSync(target.backup, target.dest), retry);
      report.restored.push(target.dest);
    } catch (err) {
      report.unresolved.push({ dest: target.dest, backup: target.backup, error: err, removeError });
    }
  }
  return report;
}

function failureMessage(cause, failed, destDir, report) {
  const detail = cause?.code
    ? `${cause.code}${cause.errno !== undefined ? ` (errno ${cause.errno})` : ''}: ${cause.message}`
    : String(cause?.message ?? cause);
  const lines = [`install-binaries: failed to install ${failed.dest}: ${detail}`];
  if (report.unresolved.length > 0) {
    lines.push('  could not restore the previous binaries:');
    for (const item of report.unresolved) {
      const reason = item.error?.code ?? String(item.error?.message ?? item.error);
      lines.push(`    ${item.dest} (backup at ${item.backup}, ${reason})`);
    }
    lines.push(`  recover by closing any running future.exe/futureos.exe and renaming the backup back, e.g.:`);
    for (const item of report.unresolved) {
      lines.push(`    move "${item.backup}" "${item.dest}"`);
    }
  } else if (report.restored.length > 0) {
    lines.push(`  restored previous binaries: ${report.restored.join(', ')}`);
  } else {
    lines.push('  no previous binaries were replaced');
  }
  if (RETRYABLE.has(cause?.code)) {
    lines.push(`  hint: close any running future.exe/futureos.exe started from ${destDir} and retry`);
  }
  return lines.join('\n');
}

/**
 * Copy each `<name>.exe` from srcDir into destDir transactionally.
 *
 * Options: fs/path (injectable for tests), attempts/retryDelayMs/sleep,
 * and log (receives one line per installed binary).
 */
export function installBinaries({
  srcDir,
  destDir,
  names,
  fs: fileSystem = fs,
  path: pathModule = path,
  attempts = DEFAULT_ATTEMPTS,
  retryDelayMs = DEFAULT_RETRY_DELAY_MS,
  sleep = defaultSleep,
  log = console.log,
} = {}) {
  if (!srcDir || !destDir || !Array.isArray(names) || names.length === 0) {
    throw new Error('install-binaries: srcDir, destDir and at least one binary name are required');
  }
  const retry = { attempts, retryDelayMs, sleep };
  fileSystem.mkdirSync(destDir, { recursive: true });
  const targets = [];
  try {
    for (const name of names) {
      const file = name.toLowerCase().endsWith('.exe') ? name : `${name}.exe`;
      const target = {
        file,
        src: pathModule.join(srcDir, file),
        dest: pathModule.join(destDir, file),
        backup: null,
        moved: false,
      };
      targets.push(target);
      target.backup = moveAside(fileSystem, target.dest, retry);
      target.moved = true;
      withRetry(() => fileSystem.copyFileSync(target.src, target.dest), retry);
    }
  } catch (err) {
    const failed = targets[targets.length - 1];
    const report = rollback(targets, fileSystem, retry);
    const error = new Error(failureMessage(err, failed, destDir, report));
    error.cause = err;
    error.report = report;
    throw error;
  }
  for (const target of targets) {
    if (target.backup) {
      try {
        fileSystem.rmSync(target.backup, { force: true });
      } catch {
        // The old image is still running; its renamed copy is harmless and a
        // later install moves the next one to a fresh .old-<n> name.
      }
    }
    log(`  installed ${target.dest}`);
  }
  return targets.map(target => target.dest);
}

/** Parse argv and run the installer, returning the process exit code. */
export function runCli(argv, options = {}) {
  const { stdout = process.stdout, stderr = process.stderr, ...installOptions } = options;
  const [srcDir, destDir, ...names] = argv;
  if (!srcDir || !destDir || names.length === 0) {
    stderr.write('usage: node scripts/install/install-binaries.mjs <srcDir> <destDir> <name>...\n');
    return 2;
  }
  try {
    installBinaries({
      srcDir,
      destDir,
      names,
      log: text => stdout.write(`${text}\n`),
      ...installOptions,
    });
    return 0;
  } catch (err) {
    stderr.write(`${err instanceof Error ? err.message : String(err)}\n`);
    return 1;
  }
}

const invokedDirectly = process.argv[1]
  && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;
if (invokedDirectly) {
  process.exitCode = runCli(process.argv.slice(2));
}
