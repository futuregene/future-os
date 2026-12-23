// System resources as a app backend: CPU, memory, swap, GPU, disks and
// network, sampled on demand.
//
// Everything here is the standard library plus the operating system's own tools
// (`vm_stat`, `df`, `netstat`, `system_profiler`, `ioreg`, `nvidia-smi`). Each
// probe is guarded: a machine that does not report a category gets an empty
// list (and the page says "未报告") rather than a failed snapshot.

import { execFile, execFileSync, spawn, type ChildProcess } from "node:child_process";
import { readFileSync, statfsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { arch, cpus, freemem, hostname, loadavg, networkInterfaces, platform, release, totalmem, uptime } from "node:os";

type Request = { dataDir: string; query: URLSearchParams };
type CpuTimes = { user: number; nice: number; sys: number; idle: number; irq: number };

function percent(busy: number, total: number): number {
  return total <= 0 ? 0 : Math.round((busy / total) * 1000) / 10;
}

function round(value: number, digits = 1): number {
  const factor = 10 ** digits;
  return Math.round(value * factor) / factor;
}

// Windows PowerShell 5.1 writes stdout in the console code page (GBK on a
// Chinese system) unless told otherwise, while Node decodes it as UTF-8. Any
// command that can print non-ASCII text must switch the encoding first.
const WIN_PS_UTF8 = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; ";

function run(command: string, args: string[], timeout = 3000): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(command, args, { timeout, windowsHide: true, maxBuffer: 4 * 1024 * 1024 }, (error, stdout) => {
      if (error) reject(error);
      else resolve(String(stdout));
    });
  });
}

// ── Windows background sampler ─────────────────────────────────────────────
//
// On Windows the Node CPU counters and the per-core performance counters both
// report zero idle time on the E-cores of hybrid CPUs, which makes them look
// permanently 100% busy. The network counters are not available through Node
// at all, and the page file has to be read from WMI. One persistent PowerShell
// process samples the trustworthy sources once a second and streams JSON lines;
// the request path only reads the latest sample.

interface WindowsSample {
  at: number;
  cpu: number | null;
  physicalCores: number | null;
  logicalCores: number | null;
  net: Array<{ name: string; rx: number; tx: number }>;
  pageTotalMb: number;
  pageUsedMb: number;
  pageCount: number;
}

let winSample: WindowsSample | null = null;
let winChild: ChildProcess | null = null;
let winRestartTimer: ReturnType<typeof setTimeout> | null = null;
let winDisposed = false;

const WIN_SAMPLER_SCRIPT = `
$ErrorActionPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$cores = [Environment]::ProcessorCount
function Read-ProcCpu {
  $sum = 0.0
  foreach ($p in (Get-Process)) {
    if ($null -ne $p.CPU) { $sum += [double]$p.CPU }
  }
  return $sum
}
function Read-Nets {
  $list = @()
  foreach ($ni in [System.Net.NetworkInformation.NetworkInterface]::GetAllNetworkInterfaces()) {
    $t = [string]$ni.NetworkInterfaceType
    if ($t -eq 'Loopback' -or $t -eq 'Tunnel') { continue }
    $s = $ni.GetIPv4Statistics()
    $list += [pscustomobject]@{ name = $ni.Name; rx = [double]$s.BytesReceived; tx = [double]$s.BytesSent }
  }
  return @($list)
}
function Read-Page {
  $total = 0.0; $used = 0.0; $count = 0
  foreach ($p in (Get-CimInstance Win32_PageFileUsage)) {
    if ($null -eq $p) { continue }
    $total += [double]$p.AllocatedBaseSize
    $used += [double]$p.CurrentUsage
    $count += 1
  }
  return [pscustomobject]@{ total = $total; used = $used; count = $count }
}
function Emit($cpu, $physical, $logical, $nets, $page) {
  $obj = [pscustomobject]@{
    at = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    cpu = $cpu
    physicalCores = $physical
    logicalCores = $logical
    net = @($nets)
    pageTotalMb = [math]::Round([double]$page.total, 1)
    pageUsedMb = [math]::Round([double]$page.used, 1)
    pageCount = [int]$page.count
  }
  Write-Output ($obj | ConvertTo-Json -Compress -Depth 5)
  [Console]::Out.Flush()
}

$page = Read-Page
$nets = Read-Nets
Emit $null $null $null $nets $page
$prevTicks = [DateTime]::UtcNow.Ticks
$prevProc = Read-ProcCpu
$pageAt = $prevTicks
$physical = $null; $logical = $null; $topoDone = $false; $iteration = 0

while ($true) {
  Start-Sleep -Milliseconds 1000
  $nowTicks = [DateTime]::UtcNow.Ticks
  $elapsed = ($nowTicks - $prevTicks) / 10000000.0
  $curProc = Read-ProcCpu
  $cpuPct = $null
  if ($elapsed -gt 0.05) {
    $delta = $curProc - $prevProc
    if ($delta -lt 0) { $delta = 0 }
    $busyCores = $delta / $elapsed
    if ($busyCores -gt $cores) { $busyCores = $cores }
    $cpuPct = [math]::Round(($busyCores / $cores) * 100.0, 1)
  }
  $prevProc = $curProc
  $prevTicks = $nowTicks
  $iteration += 1
  if (-not $topoDone -and $iteration -ge 2) {
    $info = Get-CimInstance Win32_Processor | Select-Object -First 1
    if ($null -ne $info) {
      $physical = [int]$info.NumberOfCores
      $logical = [int]$info.NumberOfLogicalProcessors
    }
    $topoDone = $true
  }
  if (($nowTicks - $pageAt) -gt 40000000) { $page = Read-Page; $pageAt = $nowTicks }
  Emit $cpuPct $physical $logical (Read-Nets) $page
}
`;
function parseWindowsLine(line: string): void {
  try {
    const raw = JSON.parse(line) as Record<string, unknown>;
    const numberOrNull = (value: unknown): number | null =>
      typeof value === "number" && Number.isFinite(value) ? value : null;
    const rawNets = Array.isArray(raw.net) ? raw.net : raw.net ? [raw.net] : [];
    const net = rawNets
      .map((entry) => {
        const item = (entry && typeof entry === "object" ? entry : {}) as Record<string, unknown>;
        return {
          name: String(item.name ?? ""),
          rx: Number(item.rx) || 0,
          tx: Number(item.tx) || 0,
        };
      })
      .filter(entry => entry.name);
    const cpu = numberOrNull(raw.cpu);
    winSample = {
      at: Date.now(),
      cpu: cpu ?? winSample?.cpu ?? null,
      physicalCores: numberOrNull(raw.physicalCores) ?? winSample?.physicalCores ?? null,
      logicalCores: numberOrNull(raw.logicalCores) ?? winSample?.logicalCores ?? null,
      net,
      pageTotalMb: Number(raw.pageTotalMb) || 0,
      pageUsedMb: Number(raw.pageUsedMb) || 0,
      pageCount: Number(raw.pageCount) || 0,
    };
  } catch {
    // A malformed line is skipped; the next sample arrives in a second.
  }
}

function startWindowsSampler(): void {
  if (process.platform !== "win32" || winChild || winDisposed) return;
  const child = spawn("powershell.exe", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", WIN_SAMPLER_SCRIPT], {
    windowsHide: true,
    stdio: ["ignore", "pipe", "pipe"],
  });
  winChild = child;
  let buffer = "";
  child.stdout?.setEncoding("utf8");
  child.stdout?.on("data", (chunk: string) => {
    buffer += chunk;
    let index = buffer.indexOf("\n");
    while (index >= 0) {
      const line = buffer.slice(0, index).trim();
      buffer = buffer.slice(index + 1);
      if (line) parseWindowsLine(line);
      index = buffer.indexOf("\n");
    }
  });
  child.on("error", () => {});
  child.on("exit", () => {
    if (winChild === child) winChild = null;
    if (!winDisposed) {
      winRestartTimer = setTimeout(() => {
        winRestartTimer = null;
        startWindowsSampler();
      }, 2000);
    }
  });
}

// ── CPU ────────────────────────────────────────────────────────────────────

let previousCpu = cpus();

// Windows has no load average, so derive one from CPU time deltas: the
// average busy fraction over a window times the logical core count, which is
// what the Unix load average approximates (runnable work per core).
const LOAD_WINDOWS_SECONDS = [60, 300, 900] as const;
const loadIntervals: Array<{ at: number; busy: number; total: number }> = [];

function recordLoadInterval(busy: number, total: number): void {
  if (process.platform !== "win32" || total <= 0) return;
  const at = Date.now();
  loadIntervals.push({ at, busy, total });
  const cutoff = at - 15 * 60_000;
  while (loadIntervals.length > 0 && loadIntervals[0].at < cutoff) loadIntervals.shift();
}

function readLoad(cores: number): number[] {
  if (process.platform !== "win32") {
    return loadavg().map(value => Math.round(value * 100) / 100);
  }
  const now = Date.now();
  return LOAD_WINDOWS_SECONDS.map((seconds) => {
    const cutoff = now - seconds * 1000;
    let busy = 0;
    let total = 0;
    for (const interval of loadIntervals) {
      if (interval.at < cutoff) continue;
      busy += interval.busy;
      total += interval.total;
    }
    if (total <= 0) return 0;
    const value = (busy / total) * cores;
    return Math.round(value * 100) / 100;
  });
}

// Hybrid CPUs (Intel P-cores + E-cores) have 2 threads per P-core and one per
// E-core. Given cores and logical threads, the number of P threads is
// 2 * (logical - physical); everything after that is an E-core.
function pThreadCount(sample: WindowsSample | null): number | null {
  if (!sample?.physicalCores || !sample?.logicalCores) return null;
  const cores = sample.logicalCores;
  const physical = sample.physicalCores;
  if (cores > physical && cores - physical < physical) return 2 * (cores - physical);
  return cores;
}

function readCpu() {
  const now = cpus();
  const windowsSample = process.platform === "win32" && winSample && Date.now() - winSample.at < 15_000 ? winSample : null;
  if (process.platform === "win32") {
    const ready = windowsSample != null && windowsSample.cpu != null
      && windowsSample.physicalCores != null && windowsSample.logicalCores != null;
    if (!ready) {
      // The sampler takes about a second to warm up; show unavailable cores
      // instead of flashing the phantom 100% E-core bars.
      previousCpu = now;
      const usage = windowsSample?.cpu ?? 0;
      if (windowsSample?.cpu != null) recordLoadInterval(usage, 100);
      return {
        usage,
        perCore: now.map(() => null),
        cores: now.length,
        physical: physicalCoreCount(),
        model: now[0]?.model?.trim() ?? "unknown",
        speedMhz: now[0]?.speed ?? 0,
      };
    }
  }
  const pThreads = pThreadCount(windowsSample);
  const hybrid = pThreads != null && windowsSample != null && pThreads < windowsSample.logicalCores;
  const perCore: Array<number | null> = [];
  let busyTicks = 0;
  let totalTicks = 0;
  now.forEach((core, index) => {
    const before = (previousCpu[index]?.times ?? core.times) as CpuTimes;
    const after = core.times as CpuTimes;
    const delta = {
      user: after.user - before.user,
      nice: after.nice - before.nice,
      sys: after.sys - before.sys,
      idle: after.idle - before.idle,
      irq: after.irq - before.irq,
    };
    const total = delta.user + delta.nice + delta.sys + delta.idle + delta.irq;
    const busy = total - delta.idle;
    // On Windows hybrid CPUs the E-core counters never report idle time; the
    // bar is shown as unavailable instead of a permanent 100%. (E-cores are
    // the threads after the hyper-threaded P-cores.)
    const unreported = process.platform === "win32" && hybrid && index >= (pThreads as number);
    if (unreported) {
      perCore.push(null);
    } else {
      perCore.push(percent(busy, total));
    }
    busyTicks += busy;
    totalTicks += total;
  });
  previousCpu = now;

  let usage: number;
  if (windowsSample && windowsSample.cpu != null) {
    // Process CPU time still accounts for work on E-cores, unlike the broken
    // per-core idle counters.
    usage = windowsSample.cpu;
    recordLoadInterval(usage, 100);
  } else {
    usage = percent(busyTicks, totalTicks);
    recordLoadInterval(busyTicks, totalTicks);
  }
  return {
    usage,
    perCore,
    cores: now.length,
    physical: physicalCoreCount(),
    model: now[0]?.model?.trim() ?? "unknown",
    speedMhz: now[0]?.speed ?? 0,
  };
}

let physical: number | null | undefined;
function physicalCoreCount(): number | null {
  if (physical !== undefined) return physical;
  try {
    if (process.platform === "darwin") {
      physical = Number.parseInt(execFileSync("sysctl", ["-n", "hw.physicalcpu"], { timeout: 1000 }).toString().trim(), 10) || null;
    } else if (process.platform === "linux") {
      const raw = readFileSync("/proc/cpuinfo", "utf8");
      const cores = new Set<string>();
      let physicalId = "0";
      for (const line of raw.split("\n")) {
        const field = line.match(/^(physical id|core id)\s*:\s*(\S+)/);
        if (!field) continue;
        if (field[1] === "physical id") physicalId = field[2];
        else cores.add(`${physicalId}:${field[2]}`);
      }
      physical = cores.size > 0 ? cores.size : null;
    } else if (process.platform === "win32") {
      const sample = winSample;
      if (sample?.physicalCores) {
        physical = sample.physicalCores;
        return physical;
      }
      return null;
    } else {
      physical = null;
    }
  } catch {
    physical = null;
  }
  return physical;
}

// ── Memory and swap ─────────────────────────────────────────────────────────

interface SwapInfo {
  total: number;
  used: number;
  free: number;
  usage: number;
}

interface MemoryInfo {
  total: number;
  used: number;
  free: number;
  cache: number;
  usage: number;
  swap: SwapInfo | null;
}

async function readLinuxMemory(): Promise<MemoryInfo | null> {
  try {
    const raw = await readFile("/proc/meminfo", "utf8");
    const values = new Map<string, number>();
    for (const line of raw.split("\n")) {
      const match = line.match(/^(\w+):\s+(\d+)/);
      if (match) values.set(match[1], Number(match[2]) * 1024);
    }
    const total = values.get("MemTotal") ?? totalmem();
    const available = values.get("MemAvailable") ?? freemem();
    const swapTotal = values.get("SwapTotal") ?? 0;
    const swapFree = values.get("SwapFree") ?? 0;
    const swapUsed = Math.max(0, swapTotal - swapFree);
    const cached = (values.get("Cached") ?? 0) + (values.get("Buffers") ?? 0);
    return {
      total,
      used: Math.max(0, total - available),
      free: available,
      cache: cached,
      usage: percent(total - available, total),
      swap: swapTotal > 0
        ? { total: swapTotal, used: swapUsed, free: swapFree, usage: percent(swapUsed, swapTotal) }
        : null,
    };
  } catch {
    return null;
  }
}

// Swap totals change rarely; spawning `sysctl` on every 2 s sample was half of
// the memory probe's process cost.
let swapRawCache: { at: number; raw: string } | null = null;

async function readSwapRaw(): Promise<string> {
  if (swapRawCache && Date.now() - swapRawCache.at < 30_000) return swapRawCache.raw;
  const raw = await run("sysctl", ["-n", "vm.swapusage"]).catch(() => "");
  if (raw) swapRawCache = { at: Date.now(), raw };
  return raw;
}

async function readDarwinMemory(): Promise<MemoryInfo | null> {
  try {
    const [vm, swapRaw] = await Promise.all([
      run("vm_stat", []),
      readSwapRaw(),
    ]);
    const pageMatch = vm.match(/page size of (\d+) bytes/);
    const pageSize = pageMatch ? Number(pageMatch[1]) : 4096;
    const pages = new Map<string, number>();
    for (const line of vm.split("\n")) {
      const match = line.match(/^"?([^":]+)"?:\s+(\d+)/);
      if (match) pages.set(match[1].trim(), Number(match[2]));
    }
    const total = totalmem();
    const freePages = pages.get("Pages free") ?? 0;
    const inactive = pages.get("Pages inactive") ?? 0;
    const speculative = pages.get("Pages speculative") ?? 0;
    const purgeable = pages.get("Pages purgeable") ?? 0;
    // macOS keeps a lot of file cache in "inactive"; counting only "free" pages
    // showed every Mac at ~99% memory use. Available = free + reclaimable cache.
    const available = (freePages + inactive + speculative) * pageSize;
    const used = Math.max(0, total - available);

    let swap: SwapInfo | null = null;
    const swapTotal = swapRaw.match(/total\s*=\s*([\d.]+)([MG])/);
    const swapUsed = swapRaw.match(/used\s*=\s*([\d.]+)([MG])/);
    const swapFree = swapRaw.match(/free\s*=\s*([\d.]+)([MG])/);
    const scale = (value: string, unit: string) => Number(value) * (unit === "G" ? 1024 ** 3 : 1024 ** 2);
    if (swapTotal && swapUsed && swapFree) {
      const totalBytes = scale(swapTotal[1], swapTotal[2]);
      const usedBytes = scale(swapUsed[1], swapUsed[2]);
      swap = {
        total: totalBytes,
        used: usedBytes,
        free: scale(swapFree[1], swapFree[2]),
        usage: percent(usedBytes, totalBytes),
      };
    }
    return {
      total,
      used,
      free: available,
      cache: (inactive + speculative + purgeable) * pageSize,
      usage: percent(used, total),
      swap,
    };
  } catch {
    return null;
  }
}

async function readMemory(): Promise<MemoryInfo> {
  let info: MemoryInfo | null = null;
  if (process.platform === "linux") info = await readLinuxMemory();
  else if (process.platform === "darwin") info = await readDarwinMemory();
  if (!info) {
    const total = totalmem();
    const free = freemem();
    let swap: SwapInfo | null = null;
    if (process.platform === "win32") {
      const sample = winSample;
      const swapTotal = sample ? sample.pageTotalMb * 1024 * 1024 : 0;
      if (sample && sample.pageCount > 0 && swapTotal > 0) {
        const swapUsed = Math.max(0, Math.min(swapTotal, sample.pageUsedMb * 1024 * 1024));
        swap = {
          total: swapTotal,
          used: swapUsed,
          free: Math.max(0, swapTotal - swapUsed),
          usage: percent(swapUsed, swapTotal),
        };
      }
    }
    info = {
      total,
      used: Math.max(0, total - free),
      free,
      cache: 0,
      usage: percent(total - free, total),
      swap,
    };
  }
  return info;
}

// ── GPU ─────────────────────────────────────────────────────────────────────

interface GpuInfo {
  name: string;
  cores?: number;
  detail?: string;
  utilization?: number;
  memoryUsed?: number;
  memoryTotal?: number;
}

let gpuCache: { at: number; value: GpuInfo[] } = { at: 0, value: [] };
let gpuFlight: Promise<GpuInfo[]> | null = null;

interface GpuDisplay {
  family?: string;
  pixels?: string;
  name?: string;
  cores?: number;
}

let gpuDisplay: GpuDisplay | null = null;
let gpuDisplayFlight: Promise<void> | null = null;

// The slow half of the macOS probe. `system_profiler` takes about 300 ms and
// only supplies static display details (Metal family, display resolution);
// everything dynamic comes from `ioreg` in ~20 ms. It runs in the background
// and is reused for the life of the process, so it never decides the latency
// of the first snapshot or of the two-second poll.
function refreshGpuDisplay(): Promise<void> {
  if (process.platform !== "darwin") return Promise.resolve();
  if (gpuDisplayFlight) return gpuDisplayFlight;
  gpuDisplayFlight = (async () => {
    try {
      const raw = JSON.parse(await run("system_profiler", ["SPDisplaysDataType", "-json"], 5000));
      const entry = ((raw.SPDisplaysDataType ?? [])[0] ?? null) as Record<string, unknown> | null;
      if (!entry) return;
      const displays = (entry.spdisplays_ndrvs as Array<Record<string, unknown>>) ?? [];
      const pixels = displays.map(display => String(display._spdisplays_pixels ?? "")).filter(Boolean);
      const family = String(entry.spdisplays_mtlgpufamilysupport ?? "").replace("spdisplays_", "");
      const cores = Number.parseInt(String(entry.sppci_cores ?? ""), 10);
      gpuDisplay = {
        family: family || undefined,
        pixels: pixels[0] ?? undefined,
        name: String(entry.sppci_model ?? entry._name ?? "") || undefined,
        cores: Number.isFinite(cores) ? cores : undefined,
      };
      // Let the next poll recompose with the newly known display details.
      if (gpuCache.at > 0) gpuCache.at = 0;
    } catch {
      gpuDisplay = gpuDisplay ?? {};
    }
  })().finally(() => {
    gpuDisplayFlight = null;
  });
  return gpuDisplayFlight;
}

function gpuDetail(display: GpuDisplay | null): string | undefined {
  const detail = [display?.family && display.family.toUpperCase(), display?.pixels].filter(Boolean).join(" · ");
  return detail || undefined;
}

function probeGpu(): Promise<GpuInfo[]> {
  if (gpuFlight) return gpuFlight;
  gpuFlight = (async () => {
    let value: GpuInfo[] = [];
    try {
      if (process.platform === "darwin") {
        const stats = await run("ioreg", ["-r", "-d", "1", "-c", "IOAccelerator", "-w0"], 2500).catch(() => "");
        const utilMatches = [...stats.matchAll(/"Device Utilization %"=(\d+)/g)].map(match => Number(match[1]));
        const inUse = stats.match(/"In use system memory"=(\d+)/);
        const alloc = stats.match(/"Alloc system memory"=(\d+)/);
        const model = stats.match(/"model" = "([^"]+)"/);
        const cores = stats.match(/"gpu-core-count"=(\d+)/);
        const display = gpuDisplay;
        if (stats.trim() && (model || utilMatches.length > 0 || inUse || alloc)) {
          value = [{
            name: model?.[1] ?? display?.name ?? "GPU",
            cores: cores ? Number(cores[1]) : display?.cores,
            detail: gpuDetail(display),
            utilization: utilMatches.length > 0 ? Math.max(...utilMatches) / 100 : undefined,
            memoryUsed: inUse ? Number(inUse[1]) : undefined,
            memoryTotal: alloc ? Number(alloc[1]) : undefined,
          }];
        } else if (display?.name) {
          value = [{ name: display.name, cores: display.cores, detail: gpuDetail(display) }];
        }
        if (!gpuDisplay && !gpuDisplayFlight) void refreshGpuDisplay();
      } else if (process.platform === "linux") {
        const raw = await run("nvidia-smi", [
          "--query-gpu=name,utilization.gpu,memory.used,memory.total",
          "--format=csv,noheader,nounits",
        ]);
        value = raw.trim().split("\n").filter(Boolean).map((line) => {
          const [name, utilization, used, total] = line.split(",").map(part => part.trim());
          return {
            name,
            utilization: Number.isFinite(Number(utilization)) ? Number(utilization) / 100 : undefined,
            memoryUsed: Number(used) * 1024 * 1024,
            memoryTotal: Number(total) * 1024 * 1024,
          };
        });
      } else if (process.platform === "win32") {
        const raw = await run("powershell", [
          "-NoProfile",
          "-Command",
          `${WIN_PS_UTF8}Get-CimInstance Win32_VideoController | ForEach-Object { $_.Name }`,
        ]);
        value = raw.trim().split(/\r?\n/).filter(Boolean).map(name => ({ name }));
      }
    } catch {
      value = [];
    }
    gpuCache = { at: Date.now(), value };
    return value;
  })().finally(() => {
    gpuFlight = null;
  });
  return gpuFlight;
}

async function readGpu(): Promise<GpuInfo[]> {
  if (gpuCache.at > 0 && Date.now() - gpuCache.at < 5000) return gpuCache.value;
  if (gpuCache.at > 0) {
    // Serve the previous sample while the probe refreshes in the background.
    void probeGpu();
    return gpuCache.value;
  }
  // First sample: kick off the slow display probe but answer with the fast one.
  void refreshGpuDisplay();
  return probeGpu();
}

// ── Disks ───────────────────────────────────────────────────────────────────

interface DiskInfo {
  mount: string;
  label: string;
  total: number;
  used: number;
  available: number;
  usage: number;
}

// Disk usage moves slowly compared with the 2 s sample cadence; caching it
// removes one `df` spawn from most samples.
let diskCache: { at: number; value: DiskInfo[] } | null = null;
let diskFlight: Promise<DiskInfo[]> | null = null;

function refreshDisks(): Promise<DiskInfo[]> {
  if (diskFlight) return diskFlight;
  diskFlight = probeDisks().then((value) => {
    diskCache = { at: Date.now(), value };
    return value;
  }).finally(() => {
    diskFlight = null;
  });
  return diskFlight;
}

async function readDisks(): Promise<DiskInfo[]> {
  if (diskCache && Date.now() - diskCache.at < 10_000) return diskCache.value;
  if (diskCache) {
    // Serve the previous list while the probe refreshes in the background.
    void refreshDisks();
    return diskCache.value;
  }
  return refreshDisks();
}

// Volume labels and drive types change rarely; the sizes come from statfs
// every ten seconds, so only the drive list needs a PowerShell call.
let windowsDrives: { at: number; value: Array<{ mount: string; volume: string; fs: string }> } | null = null;

async function readWindowsDrives(): Promise<Array<{ mount: string; volume: string; fs: string }>> {
  if (windowsDrives && Date.now() - windowsDrives.at < 60_000) return windowsDrives.value;
  try {
    const raw = await run("powershell", [
      "-NoProfile",
      "-Command",
      `${WIN_PS_UTF8}Get-CimInstance Win32_LogicalDisk -Filter "DriveType=3" | Select-Object DeviceID,VolumeName,FileSystem | ConvertTo-Json -Compress`,
    ], 5000);
    let parsed = JSON.parse(raw.trim() || "[]");
    if (!Array.isArray(parsed)) parsed = [parsed];
    const value = parsed
      .map((entry: Record<string, unknown>) => ({
        mount: String(entry.DeviceID ?? "").trim(),
        volume: String(entry.VolumeName ?? "").trim(),
        fs: String(entry.FileSystem ?? "").trim(),
      }))
      .filter(entry => entry.mount);
    if (value.length > 0) windowsDrives = { at: Date.now(), value };
    return value;
  } catch {
    return windowsDrives?.value ?? [];
  }
}

async function probeWindowsDisks(): Promise<DiskInfo[]> {
  const drives = await readWindowsDrives();
  const disks: DiskInfo[] = [];
  for (const drive of drives) {
    try {
      const stat = statfsSync(`${drive.mount}/`);
      const bsize = Number(stat.bsize);
      const total = Number(stat.blocks) * bsize;
      const available = Number(stat.bavail) * bsize;
      const used = Math.max(0, total - available);
      if (total <= 0) continue;
      const fallback = drive.mount.toUpperCase() === "C:" ? "系统盘" : "本地磁盘";
      disks.push({
        mount: drive.mount,
        label: drive.volume || fallback,
        total,
        used,
        available,
        usage: percent(used, total),
      });
    } catch {
      // A drive that is not ready or not mounted is skipped.
    }
  }
  return disks.sort((a, b) => b.total - a.total).slice(0, 5);
}

async function probeDisks(): Promise<DiskInfo[]> {
  if (process.platform === "win32") return probeWindowsDisks();
  try {
    const raw = await run("df", ["-kP"]);
    const rows: Array<{ fs: string; total: number; used: number; available: number; usage: number; mount: string }> = [];
    for (const line of raw.split("\n")) {
      const match = line.match(/^(\S+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)%\s+(.+)$/);
      if (!match) continue;
      const mount = match[6].trim();
      rows.push({
        fs: match[1],
        total: Number(match[2]) * 1024,
        used: Number(match[3]) * 1024,
        available: Number(match[4]) * 1024,
        usage: Number(match[5]),
        mount,
      });
    }
    const isMac = process.platform === "darwin";
    const hasDataVolume = isMac && rows.some(row => row.mount === "/System/Volumes/Data");
    const excludedPrefixes = ["/System/Volumes/", "/private/", "/dev", "/proc", "/sys", "/run", "/snap", "/boot", "/var/lib/docker"];
    const seen = new Set<string>();
    const picked = rows.filter((row) => {
      if (row.fs === "devfs" || row.fs.startsWith("map ")) return false;
      if (row.total <= 0) return false;
      if (isMac) {
        // APFS mounts the data volume at /System/Volumes/Data and the sealed
        // system volume at /; only the data volume is interesting. External
        // disks show up under /Volumes.
        if (row.mount === "/System/Volumes/Data") return true;
        if (row.mount === "/") return !hasDataVolume;
        return row.mount.startsWith("/Volumes/");
      }
      if (excludedPrefixes.some(prefix => row.mount.startsWith(prefix))) return false;
      if (row.total < 1024 ** 3) return false;
      return true;
    }).filter((row) => {
      // The same device mounted twice is one disk.
      const key = `${row.fs}:${row.total}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    }).sort((a, b) => b.total - a.total).slice(0, 5);

    return picked.map((row) => ({
      mount: row.mount,
      label: row.mount === "/System/Volumes/Data" ? "数据卷" : row.mount === "/" ? "系统盘" : row.mount.split("/").filter(Boolean).pop() ?? row.mount,
      total: row.total,
      used: row.used,
      available: row.available,
      usage: row.usage,
    }));
  } catch {
    return [];
  }
}

// ── Network ─────────────────────────────────────────────────────────────────

interface InterfaceCounters {
  rx: number;
  tx: number;
}

async function readInterfaceCounters(): Promise<Map<string, InterfaceCounters>> {
  const counters = new Map<string, InterfaceCounters>();
  if (process.platform === "linux") {
    try {
      const raw = await readFile("/proc/net/dev", "utf8");
      for (const line of raw.split("\n").slice(2)) {
        const match = line.match(/^\s*([^:]+):\s*(.+)$/);
        if (!match) continue;
        const fields = match[2].trim().split(/\s+/);
        counters.set(match[1].trim(), { rx: Number(fields[0]) || 0, tx: Number(fields[8]) || 0 });
      }
    } catch {
      // ignore
    }
    return counters;
  }
  if (process.platform === "darwin") {
    try {
      const raw = await run("netstat", ["-ibn"]);
      for (const line of raw.split("\n")) {
        const fields = line.trim().split(/\s+/);
        const link = fields.findIndex(field => field.startsWith("<Link#"));
        if (link < 0) continue;
        const name = fields[0];
        // The Network column is `<Link#N>`; an Address column is present on
        // most interfaces (MAC / link-local) and absent on some (lo0's first
        // row), so skip it by shape rather than by a fixed index.
        let index = link + 1;
        if (index < fields.length && !/^\d+$/.test(fields[index])) index += 1;
        // From Ipkts: Ipkts Ierrs Ibytes Opkts Oerrs Obytes Coll.
        const rx = Number(fields[index + 2]) || 0;
        const tx = Number(fields[index + 5]) || 0;
        counters.set(name, { rx, tx });
      }
    } catch {
      // ignore
    }
  }
  if (process.platform === "win32") {
    const sample = winSample;
    if (sample) {
      for (const entry of sample.net) {
        counters.set(entry.name, { rx: entry.rx, tx: entry.tx });
      }
    }
  }
  return counters;
}

let lastNetwork: { at: number; counters: Map<string, InterfaceCounters> } | null = null;

interface NetworkInterfaceInfo {
  name: string;
  address: string | null;
  family: string;
  rxRate: number;
  txRate: number;
  rx: number;
  tx: number;
}

async function readNetwork() {
  const counters = await readInterfaceCounters();
  const now = Date.now();
  const previous = lastNetwork;
  const elapsed = previous ? (now - previous.at) / 1000 : 0;
  const addresses = networkInterfaces();
  const interfaces: NetworkInterfaceInfo[] = [];

  for (const [name, entries] of Object.entries(addresses)) {
    if (!entries?.length || entries.some(entry => entry.internal)) continue;
    const count = counters.get(name);
    const before = previous?.counters.get(name);
    const rxRate = count && before && elapsed > 0 ? Math.max(0, count.rx - before.rx) / elapsed : 0;
    const txRate = count && before && elapsed > 0 ? Math.max(0, count.tx - before.tx) / elapsed : 0;
    const primary = entries?.find(entry => entry.family === "IPv4") ?? entries?.[0];
    interfaces.push({
      name,
      address: primary?.address ?? null,
      family: primary?.family ?? "",
      rxRate,
      txRate,
      rx: count?.rx ?? 0,
      tx: count?.tx ?? 0,
    });
  }
  if (counters.size > 0) lastNetwork = { at: now, counters };
  interfaces.sort((a, b) => (b.rxRate + b.txRate) - (a.rxRate + a.txRate));

  const rxRate = interfaces.reduce((sum, entry) => sum + entry.rxRate, 0);
  const txRate = interfaces.reduce((sum, entry) => sum + entry.txRate, 0);
  return {
    rxRate,
    txRate,
    interfaces: interfaces.slice(0, 5),
  };
}

// ── Snapshot ────────────────────────────────────────────────────────────────

interface Sample {
  at: number;
  cpu: number;
  memory: number;
  gpu: number | null;
  netRx?: number;
  netTx?: number;
}

const HISTORY: Sample[] = [];
const HISTORY_LIMIT = 90;

async function snapshot() {
  const [memory, gpuList, disks, network] = await Promise.all([
    readMemory(),
    readGpu(),
    readDisks(),
    readNetwork(),
  ]);
  const cpu = readCpu();
  const gpuUsage = gpuList.find(gpu => gpu.utilization !== undefined)?.utilization ?? null;
  HISTORY.push({
    at: Date.now(),
    cpu: cpu.usage,
    memory: memory.usage,
    gpu: gpuUsage,
    netRx: network.rxRate,
    netTx: network.txRate,
  });
  if (HISTORY.length > HISTORY_LIMIT) HISTORY.shift();
  return {
    at: Date.now(),
    host: {
      name: hostname(),
      platform: platform(),
      arch: arch(),
      release: release(),
      uptime: uptime(),
    },
    cpu,
    memory,
    gpu: gpuList,
    disks,
    network,
    load: readLoad(cpu.cores),
    history: HISTORY,
  };
}

function summarize(data: Awaited<ReturnType<typeof snapshot>>) {
  return {
    at: data.at,
    cpu: data.cpu.usage,
    memory: data.memory.usage,
    gpu: data.gpu[0]?.utilization ?? null,
    disk: data.disks[0]?.usage ?? null,
    cpuHistory: data.history.slice(-24).map(sample => sample.cpu),
  };
}

export const routes = {
  "GET /snapshot": (_request: Request) => snapshot(),
  "GET /summary": async (_request: Request) => summarize(await snapshot()),
  "POST /refresh": async (_request: Request) => ({
    refreshed: true,
    ...summarize(await snapshot()),
  }),
};

export function health() {
  return { ok: true, platform: process.platform, cores: cpus().length };
}

export function dispose() {
  winDisposed = true;
  if (winRestartTimer) {
    clearTimeout(winRestartTimer);
    winRestartTimer = null;
  }
  if (winChild) {
    try { winChild.kill(); } catch { /* already gone */ }
    winChild = null;
  }
}

if (process.platform === "win32") startWindowsSampler();
void snapshot().catch(() => {});
