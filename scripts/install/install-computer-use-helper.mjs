#!/usr/bin/env node
// Install the built native Computer Use helper on Windows into
// %LOCALAPPDATA%\FutureOS\Helpers\future-computer-use-helper.exe.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const src = process.env.FUTURE_COMPUTER_USE_HELPER_SRC
  || path.join(root, 'target', 'release', 'future-computer-use-helper.exe');
const localAppData = process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local');
const destDir = process.env.FUTURE_COMPUTER_USE_HELPER_DIR || path.join(localAppData, 'FutureOS', 'Helpers');
const dest = path.join(destDir, 'future-computer-use-helper.exe');

if (!fs.existsSync(src)) {
  console.error(`install-computer-use-helper: helper not built at ${src}`);
  process.exit(1);
}
fs.mkdirSync(destDir, { recursive: true });
fs.rmSync(dest, { force: true });
fs.copyFileSync(src, dest);
console.log(`  installed ${dest}`);
