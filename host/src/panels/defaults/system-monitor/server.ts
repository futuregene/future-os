// System resources as a panel backend: CPU, memory, swap, GPU, disks and
// network, sampled on demand.
//
// Everything here is the standard library plus the operating system's own tools
// (`vm_stat`, `df`, `netstat`, `system_profiler`, `ioreg`, `nvidia-smi`). Each
// probe is guarded: a machine that does not report a category gets an empty
// list (and the page says "未报告") rather than a failed snapshot.

import { execFile, execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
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

function run(command: string, args: string[], timeout = 3000): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(command, args, { timeout, windowsHide: true, maxBuffer: 4 * 1024 * 1024 }, (error, stdout) => {
      if (error) reject(error);
      else resolve(String(stdout));
    });
  });
}

// ── CPU ────────────────────────────────────────────────────────────────────

let previousCpu = cpus();

function readCpu() {
  const now = cpus();
  const perCore: number[] = [];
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
    perCore.push(percent(busy, total));
    busyTicks += busy;
    totalTicks += total;
  });
  previousCpu = now;
  return {
    usage: percent(busyTicks, totalTicks),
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
    info = {
      total,
      used: Math.max(0, total - free),
      free,
      cache: 0,
      usage: percent(total - free, total),
      swap: null,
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
          "Get-CimInstance Win32_VideoController | ForEach-Object { $_.Name }",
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

async function readDisks(): Promise<DiskInfo[]> {
  if (diskCache && Date.now() - diskCache.at < 10_000) return diskCache.value;
  const value = await probeDisks();
  diskCache = { at: Date.now(), value };
  return value;
}

async function probeDisks(): Promise<DiskInfo[]> {
  if (process.platform === "win32") return [];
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
    if (entries?.some(entry => entry.internal)) continue;
    const count = counters.get(name);
    if (!count && !entries?.length) continue;
    const before = previous?.counters.get(name);
    const rxRate = before && elapsed > 0 ? Math.max(0, (count?.rx ?? 0) - before.rx) / elapsed : 0;
    const txRate = before && elapsed > 0 ? Math.max(0, (count?.tx ?? 0) - before.tx) / elapsed : 0;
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
  lastNetwork = { at: now, counters };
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
    load: loadavg().map(value => Math.round(value * 100) / 100),
    history: HISTORY,
  };
}

export const routes = {
  "GET /snapshot": (_request: Request) => snapshot(),
  "GET /summary": async (_request: Request) => {
    const data = await snapshot();
    return {
      at: data.at,
      cpu: data.cpu.usage,
      memory: data.memory.usage,
      gpu: data.gpu[0]?.utilization ?? null,
      disk: data.disks[0]?.usage ?? null,
    };
  },
};

export function health() {
  return { ok: true, platform: process.platform, cores: cpus().length };
}

void snapshot().catch(() => {});
