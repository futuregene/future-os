#!/usr/bin/env node
// Install the built native Computer Use helper on Windows into
// %LOCALAPPDATA%\FutureOS\Helpers\future-computer-use-helper.exe.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const src = process.env.FUTURE_COMPUTER_USE_HELPER_SRC
  || path.join(root, 'target', 'computer-use-helper', 'release', 'future-computer-use-helper.exe');
const localAppData = process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local');
const destDir = process.env.FUTURE_COMPUTER_USE_HELPER_DIR || path.join(localAppData, 'FutureOS', 'Helpers');
const dest = path.join(destDir, 'future-computer-use-helper.exe');

if (!fs.existsSync(src)) {
  console.error(`install-computer-use-helper: helper not built at ${src}`);
  process.exit(1);
}
fs.mkdirSync(destDir, { recursive: true });
if (fs.existsSync(dest)) {
  try {
    fs.rmSync(dest, { force: true });
  } catch (err) {
    if (err.code !== 'EPERM' && err.code !== 'EBUSY') throw err;
    // A running helper keeps its image locked on Windows. Ask the default
    // daemon to shut down, then if it is still held rename it aside: Windows
    // allows renaming a running executable even when delete is denied.
    spawnSync(dest, ['--request', '{"command":"shutdown"}'], {
      timeout: 1500,
      windowsHide: true,
      stdio: 'ignore',
    });
    try {
      fs.rmSync(dest, { force: true });
    } catch (retryErr) {
      if (retryErr.code !== 'EPERM' && retryErr.code !== 'EBUSY') throw retryErr;
      fs.renameSync(dest, `${dest}.old-${Date.now()}`);
    }
  }
}
fs.copyFileSync(src, dest);
for (const name of fs.readdirSync(destDir)) {
  if (name.startsWith(`${path.basename(dest)}.old-`)) {
    try {
      fs.rmSync(path.join(destDir, name), { force: true });
    } catch {
      // Still held by the previous helper process; clean up on a later install.
    }
  }
}
console.log(`  installed ${dest}`);
