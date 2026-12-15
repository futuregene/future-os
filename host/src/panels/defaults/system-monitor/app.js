// System resources: poll the backend every two seconds and paint five meters.
// No framework — a panel is a page, and this one only ever redraws its numbers.

const POLL_MS = 2000;
const $ = (id) => document.getElementById(id);

const ui = {
  status: $("status"),
  host: $("host"),
  platform: $("platform"),
  uptime: $("uptime"),
  clock: $("clock"),
  cpuModel: $("cpu-model"),
  cpuValue: $("cpu-value"),
  coresLabel: $("cores-label"),
  cpuLine: $("cpu-line"),
  cpuArea: $("cpu-area"),
  memLine: $("mem-line"),
  gpuLine: $("gpu-line"),
  cores: $("cores"),
  memoryValue: $("memory-value"),
  memoryTotal: $("memory-total"),
  memoryUsed: $("memory-used"),
  memoryBar: $("memory-bar"),
  memoryUsedLine: $("memory-used-line"),
  memoryFreeLine: $("memory-free-line"),
  memoryCacheLine: $("memory-cache-line"),
  swapLine: $("swap-line"),
  swapBar: $("swap-bar"),
  gpuDetail: $("gpu-detail"),
  gpuList: $("gpu-list"),
  diskDetail: $("disk-detail"),
  diskList: $("disk-list"),
  netDetail: $("net-detail"),
  netRx: $("net-rx"),
  netTx: $("net-tx"),
  netList: $("net-list"),
};

const PLATFORM_NAMES = { darwin: "macOS", win32: "Windows", linux: "Linux" };
let coreCount = 0;
let lastAt = 0;

function setStatus(state) {
  ui.status.dataset.state = state;
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text != null) node.textContent = text;
  return node;
}

/** `已运行 3 天 4 小时` from seconds. */
function formatUptime(seconds) {
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  if (days > 0) return `已运行 ${days} 天 ${hours} 小时`;
  if (hours > 0) return `已运行 ${hours} 小时 ${minutes} 分`;
  return `已运行 ${minutes} 分`;
}

function formatBytes(value) {
  if (!Number.isFinite(value)) return "—";
  if (value >= 1024 ** 4) return `${(value / 1024 ** 4).toFixed(2)} TB`;
  if (value >= 1024 ** 3) return `${(value / 1024 ** 3).toFixed(1)} GB`;
  if (value >= 1024 ** 2) return `${(value / 1024 ** 2).toFixed(0)} MB`;
  if (value >= 1024) return `${(value / 1024).toFixed(0)} KB`;
  return `${Math.round(value)} B`;
}

function formatRate(bytesPerSecond) {
  if (!Number.isFinite(bytesPerSecond) || bytesPerSecond <= 0) return "0 B/s";
  if (bytesPerSecond >= 1024 ** 2) return `${(bytesPerSecond / 1024 ** 2).toFixed(1)} MB/s`;
  if (bytesPerSecond >= 1024) return `${(bytesPerSecond / 1024).toFixed(0)} KB/s`;
  return `${Math.round(bytesPerSecond)} B/s`;
}

/** A warm tone as a meter fills: green below 60%, amber to 85%, red above. */
function tone(percent) {
  if (percent >= 85) return "var(--bad)";
  if (percent >= 60) return "var(--warn)";
  return "var(--ok)";
}

/** Smooth a point list into a cubic path and return `{ line, area }`. */
function curve(values, width, height, pad = 3) {
  if (values.length < 2) return null;
  const step = (width - pad * 2) / (values.length - 1);
  const points = values.map((value, index) => {
    const x = pad + index * step;
    const y = height - (Math.min(100, Math.max(0, value)) / 100) * (height - 8) - 4;
    return [x, y];
  });
  let line = `M ${points[0][0].toFixed(1)} ${points[0][1].toFixed(1)}`;
  for (let index = 1; index < points.length; index += 1) {
    const [px, py] = points[index - 1];
    const [cx, cy] = points[index];
    const mx = (px + cx) / 2;
    line += ` C ${mx.toFixed(1)} ${py.toFixed(1)}, ${mx.toFixed(1)} ${cy.toFixed(1)}, ${cx.toFixed(1)} ${cy.toFixed(1)}`;
  }
  return { line, area: `${line} L ${width - pad} ${height} L ${pad} ${height} Z` };
}

function renderHistory(samples) {
  const width = 600;
  const height = 140;
  const cpu = curve(samples.map(sample => sample.cpu), width, height);
  if (!cpu) {
    ui.cpuLine.setAttribute("d", "");
    ui.cpuArea.setAttribute("d", "");
    ui.memLine.setAttribute("d", "");
    ui.gpuLine.setAttribute("d", "");
    return;
  }
  ui.cpuLine.setAttribute("d", cpu.line);
  ui.cpuArea.setAttribute("d", cpu.area);
  const mem = curve(samples.map(sample => sample.memory), width, height);
  if (mem) ui.memLine.setAttribute("d", mem.line);
  // GPU only drew samples where the OS reported a utilization; a gap is a
  // missing reading, not zero, so carry the last known value forward.
  let carried = null;
  const gpu = samples.map((sample) => {
    if (sample.gpu != null) carried = sample.gpu * 100;
    return carried ?? 0;
  });
  const gpuPath = curve(gpu, width, height);
  if (gpuPath) ui.gpuLine.setAttribute("d", gpuPath.line);
}

function renderCores(perCore) {
  if (perCore.length !== coreCount) {
    coreCount = perCore.length;
    ui.cores.replaceChildren(...perCore.map(() => {
      const cell = document.createElement("div");
      cell.className = "core";
      return cell;
    }));
  }
  const cells = ui.cores.children;
  perCore.forEach((value, index) => {
    const cell = cells[index];
    if (!cell) return;
    cell.style.setProperty("--fill", `${Math.max(4, Math.min(100, value))}%`);
    cell.style.setProperty("--tone", tone(value));
    cell.title = `核心 ${index}：${value}%`;
  });
}

function renderMemory(memory) {
  ui.memoryValue.textContent = memory.usage.toFixed(1);
  ui.memoryTotal.textContent = `共 ${formatBytes(memory.total)}`;
  ui.memoryUsed.textContent = `${formatBytes(memory.used)} 已用`;
  ui.memoryBar.style.width = `${Math.max(2, Math.min(100, memory.usage))}%`;
  ui.memoryBar.style.background = `linear-gradient(90deg, color-mix(in srgb, ${tone(memory.usage)} 70%, transparent), ${tone(memory.usage)})`;
  ui.memoryUsedLine.textContent = formatBytes(memory.used);
  ui.memoryFreeLine.textContent = formatBytes(memory.free);
  ui.memoryCacheLine.textContent = memory.cache ? formatBytes(memory.cache) : "—";
  if (memory.swap) {
    const swap = memory.swap;
    ui.swapLine.textContent = `${formatBytes(swap.used)} / ${formatBytes(swap.total)} · ${swap.usage.toFixed(0)}%`;
    ui.swapBar.style.width = `${Math.max(2, Math.min(100, swap.usage))}%`;
  } else {
    ui.swapLine.textContent = "未启用";
    ui.swapBar.style.width = "0%";
  }
}

function renderGpu(gpus) {
  if (!gpus.length) {
    ui.gpuDetail.textContent = "未报告";
    ui.gpuList.replaceChildren(el("p", "placeholder", "这台机器没有向系统报告 GPU。"));
    return;
  }
  ui.gpuDetail.textContent = gpus.length > 1 ? `${gpus.length} 块` : "已连接";
  ui.gpuList.replaceChildren(...gpus.map((gpu) => {
    const card = el("div", "gpu");
    card.appendChild(el("div", "gpu-name", gpu.name));
    card.appendChild(el("div", "gpu-detail", gpu.detail || (gpu.memoryTotal ? "" : "无实时利用率（系统未提供）")));
    const specs = [];
    if (gpu.cores) specs.push(["核心", String(gpu.cores)]);
    if (gpu.memoryTotal) specs.push(["显存占用", `${formatBytes(gpu.memoryUsed ?? 0)} / ${formatBytes(gpu.memoryTotal)}`]);
    if (gpu.utilization != null) specs.push(["利用率", `${(gpu.utilization * 100).toFixed(0)}%`]);
    if (specs.length) {
      const row = el("div", "gpu-specs");
      for (const [label, value] of specs) {
        const cell = el("div");
        cell.appendChild(el("strong", "", value));
        cell.appendChild(el("span", "", label));
        row.appendChild(cell);
      }
      card.appendChild(row);
    }
    if (gpu.utilization != null) {
      const util = el("div", "gpu-util");
      const fill = el("i");
      fill.style.width = `${Math.max(2, Math.min(100, gpu.utilization * 100))}%`;
      util.appendChild(fill);
      card.appendChild(util);
    }
    return card;
  }));
}

function renderDisks(disks) {
  if (!disks.length) {
    ui.diskDetail.textContent = "未报告";
    ui.diskList.replaceChildren(el("p", "placeholder", "这台机器没有可读取的卷。"));
    return;
  }
  ui.diskDetail.textContent = `${disks.length} 个卷`;
  ui.diskList.replaceChildren(...disks.map((disk) => {
    const row = el("div", "row");
    const head = el("div", "row-head");
    const name = el("div", "row-name");
    name.appendChild(el("span", "row-title", disk.label));
    name.appendChild(el("span", "row-sub", disk.mount));
    head.appendChild(name);
    const stat = el("span", "mono row-stat", `${disk.usage}%`);
    stat.style.color = tone(disk.usage);
    head.appendChild(stat);
    row.appendChild(head);
    const bar = el("div", "bar bar-thin");
    const fill = el("div", "bar-fill");
    fill.style.width = `${Math.max(2, Math.min(100, disk.usage))}%`;
    fill.style.background = `linear-gradient(90deg, color-mix(in srgb, ${tone(disk.usage)} 70%, transparent), ${tone(disk.usage)})`;
    bar.appendChild(fill);
    row.appendChild(bar);
    row.appendChild(el("div", "row-foot", `${formatBytes(disk.used)} 已用 · ${formatBytes(disk.available)} 可用 · 共 ${formatBytes(disk.total)}`));
    return row;
  }));
}

function renderNetwork(network) {
  ui.netRx.textContent = formatRate(network.rxRate);
  ui.netTx.textContent = formatRate(network.txRate);
  const interfaces = (network.interfaces ?? []).filter(entry => entry.rxRate > 0 || entry.txRate > 0 || entry.rx > 0 || entry.tx > 0);
  ui.netDetail.textContent = `${interfaces.length} 个接口`;
  if (!interfaces.length) {
    ui.netList.replaceChildren(el("p", "placeholder", "没有活动的网络接口。"));
    return;
  }
  ui.netList.replaceChildren(...interfaces.slice(0, 5).map((entry) => {
    const row = el("div", "row row-net");
    const head = el("div", "row-head");
    const name = el("div", "row-name");
    name.appendChild(el("span", "row-title", entry.name));
    name.appendChild(el("span", "row-sub", entry.address ?? "—"));
    head.appendChild(name);
    head.appendChild(el("span", "mono row-stat", `${formatRate(entry.rxRate)} ↓ · ${formatRate(entry.txRate)} ↑`));
    row.appendChild(head);
    row.appendChild(el("div", "row-foot", `累计 ↓ ${formatBytes(entry.rx)} · ↑ ${formatBytes(entry.tx)}`));
    return row;
  }));
}

function render(snapshot) {
  lastAt = snapshot.at;
  setStatus("live");

  ui.host.textContent = snapshot.host.name;
  const platformName = PLATFORM_NAMES[snapshot.host.platform] ?? snapshot.host.platform;
  ui.platform.textContent = `${platformName} ${snapshot.host.release} · ${snapshot.host.arch}`;
  ui.uptime.textContent = formatUptime(snapshot.host.uptime);
  ui.clock.textContent = new Date(snapshot.at).toLocaleTimeString("zh-CN", { hour12: false });

  const cpuLine = snapshot.cpu.physical && snapshot.cpu.physical !== snapshot.cpu.cores
    ? `${snapshot.cpu.physical} 物理核 / ${snapshot.cpu.cores} 线程`
    : `${snapshot.cpu.cores} 核`;
  ui.cpuModel.textContent = `${cpuLine} · ${snapshot.cpu.model}`;
  ui.cpuValue.textContent = snapshot.cpu.usage.toFixed(1);
  ui.coresLabel.textContent = `负载 ${snapshot.load.map(value => value.toFixed(2)).join(" / ")}`;
  renderCores(snapshot.cpu.perCore);
  renderHistory(snapshot.history ?? []);
  renderMemory(snapshot.memory);
  renderGpu(snapshot.gpu ?? []);
  renderDisks(snapshot.disks ?? []);
  renderNetwork(snapshot.network);
}

async function tick() {
  try {
    const response = await fetch("./api/snapshot");
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    render(await response.json());
  } catch (error) {
    setStatus("error");
    ui.platform.textContent = `读取失败：${error.message}`;
  }
  // A panel left open in a background tab stops polling; the dot says so.
  if (Date.now() - lastAt > 8000 && lastAt !== 0) setStatus("stale");
}

tick();
setInterval(() => {
  if (document.hidden) return;
  tick();
}, POLL_MS);
document.addEventListener("visibilitychange", () => {
  if (!document.hidden) tick();
});
