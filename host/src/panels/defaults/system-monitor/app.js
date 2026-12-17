// System resources: poll the backend every two seconds and paint the board.
// No framework — a panel is a page, and this one only ever redraws its numbers.

const POLL_MS = 2000;
const RING_C = 326.73; // 2πr for the 120-viewBox rings (r = 52)
const SVG_NS = "http://www.w3.org/2000/svg";
let gradientSeq = 0;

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
  coresCount: $("cores-count"),
  cpuRing: $("cpu-ring"),
  memoryRing: $("memory-ring"),
  cpuLine: $("cpu-line"),
  cpuArea: $("cpu-area"),
  memLine: $("mem-line"),
  gpuLine: $("gpu-line"),
  cores: $("cores"),
  memoryValue: $("memory-value"),
  memoryTotal: $("memory-total"),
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
  netDownArea: $("net-down-area"),
  netDownLine: $("net-down-line"),
  netUpLine: $("net-up-line"),
  netList: $("net-list"),
};

const PLATFORM_NAMES = { darwin: "macOS", win32: "Windows", linux: "Linux" };
let coreCount = 0;
let lastAt = 0;
/** Client-accumulated rates for the network sparkline. */
const netHistory = { rx: [], tx: [] };
const NET_LIMIT = 48;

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

/** Drive a static ring gauge (its dasharray comes from CSS). */
function setRing(circle, percent) {
  const clamped = Math.max(0, Math.min(100, Number.isFinite(percent) ? percent : 0));
  circle.style.strokeDashoffset = String(RING_C * (1 - clamped / 100));
}

/**
 * A ring dial built for a GPU or a disk: an SVG ring with its own gradient
 * and a percentage in the middle. Returns the wrapper; the caller mounts it.
 */
function dial(percent, toneColor, label) {
  const clamped = Math.max(0, Math.min(100, Number.isFinite(percent) ? percent : 0));
  const id = `dial-grad-${++gradientSeq}`;
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 120 120");
  svg.setAttribute("aria-hidden", "true");

  const defs = document.createElementNS(SVG_NS, "defs");
  const grad = document.createElementNS(SVG_NS, "linearGradient");
  grad.setAttribute("id", id);
  grad.setAttribute("x1", "0");
  grad.setAttribute("y1", "0");
  grad.setAttribute("x2", "1");
  grad.setAttribute("y2", "1");
  for (const [offset, color] of [["0%", "var(--accent)"], ["100%", toneColor]]) {
    const stop = document.createElementNS(SVG_NS, "stop");
    stop.setAttribute("offset", offset);
    stop.setAttribute("stop-color", color);
    grad.appendChild(stop);
  }
  defs.appendChild(grad);
  svg.appendChild(defs);

  const track = document.createElementNS(SVG_NS, "circle");
  track.setAttribute("class", "ring-track");
  track.setAttribute("cx", "60");
  track.setAttribute("cy", "60");
  track.setAttribute("r", "52");
  svg.appendChild(track);

  const value = document.createElementNS(SVG_NS, "circle");
  value.setAttribute("class", "ring-value");
  value.setAttribute("cx", "60");
  value.setAttribute("cy", "60");
  value.setAttribute("r", "52");
  value.setAttribute("stroke", `url(#${id})`);
  value.style.strokeDashoffset = String(RING_C * (1 - clamped / 100));
  svg.appendChild(value);

  const wrapper = el("div", "dial");
  const read = el("div", "dial-read", label);
  wrapper.append(svg, read);
  return wrapper;
}

/**
 * Smooth a point list into a cubic path and return `{ line, area }`.
 * Values are drawn on a 0..max scale (default 100, i.e. a percentage).
 */
function curve(values, width, height, options = {}) {
  if (values.length < 2) return null;
  const max = options.max ?? 100;
  const pad = options.pad ?? 3;
  const top = 8;
  const step = (width - pad * 2) / (values.length - 1);
  const points = values.map((value, index) => {
    const ratio = Math.min(1, Math.max(0, value / max));
    const x = pad + index * step;
    const y = height - ratio * (height - top) - 4;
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
  let unavailable = 0;
  perCore.forEach((value, index) => {
    const cell = cells[index];
    if (!cell) return;
    const missing = value == null || !Number.isFinite(value);
    cell.classList.toggle("core-na", missing);
    if (missing) {
      unavailable += 1;
      cell.style.setProperty("--fill", "0%");
      cell.style.setProperty("--tone", "var(--line)");
      cell.title = `核心 ${index}：系统未报告占用（能效核计数器不提供空闲时间）`;
      return;
    }
    cell.style.setProperty("--fill", `${Math.max(4, Math.min(100, value))}%`);
    cell.style.setProperty("--tone", tone(value));
    cell.title = `核心 ${index}：${value}%`;
  });
  if (ui.coresCount) {
    ui.coresCount.textContent = unavailable > 0
      ? `${perCore.length} 核 · ${unavailable} 核未报告`
      : `${perCore.length} 核`;
  }
}

function renderMemory(memory) {
  ui.memoryValue.textContent = memory.usage.toFixed(1);
  ui.memoryTotal.textContent = `共 ${formatBytes(memory.total)}`;
  setRing(ui.memoryRing, memory.usage);
  // Recolour the glow as it fills: a quiet cue that pressure is rising.
  ui.memoryRing.style.filter = `drop-shadow(0 0 6px color-mix(in srgb, ${tone(memory.usage)} 55%, transparent))`;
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

    // The dial shows memory pressure when the OS reports it, otherwise the
    // utilisation, otherwise an empty ring with the core count in the middle.
    const hasMemory = Boolean(gpu.memoryTotal);
    const memoryPercent = hasMemory ? ((gpu.memoryUsed ?? 0) / gpu.memoryTotal) * 100 : null;
    const utilPercent = gpu.utilization != null ? gpu.utilization * 100 : null;
    const dialPercent = memoryPercent ?? utilPercent ?? 0;
    const dialLabel = memoryPercent != null
      ? `${Math.round(memoryPercent)}%`
      : utilPercent != null
        ? `${Math.round(utilPercent)}%`
        : (gpu.cores ? `${gpu.cores}` : "—");
    const dialEl = dial(dialPercent, tone(dialPercent), dialLabel);
    dialEl.classList.add("gpu-dial");
    dialEl.querySelector(".dial-read")?.classList.add("gpu-dial-read");
    card.appendChild(dialEl);

    const body = el("div", "gpu-body");
    body.appendChild(el("div", "gpu-name", gpu.name));
    body.appendChild(el("div", "gpu-detail", gpu.detail || (gpu.memoryTotal ? "" : "无实时利用率（系统未提供）")));
    const specs = [];
    if (gpu.cores) specs.push(["核心", String(gpu.cores)]);
    if (gpu.memoryTotal) specs.push(["显存", `${formatBytes(gpu.memoryUsed ?? 0)} / ${formatBytes(gpu.memoryTotal)}`]);
    if (utilPercent != null) specs.push(["利用率", `${utilPercent.toFixed(0)}%`]);
    if (specs.length) {
      const row = el("div", "gpu-specs");
      for (const [label, value] of specs) {
        const cell = el("div");
        cell.appendChild(el("strong", "", value));
        cell.appendChild(el("span", "", label));
        row.appendChild(cell);
      }
      body.appendChild(row);
    }
    if (utilPercent != null) {
      const util = el("div", "gpu-util");
      const fill = el("i");
      fill.style.width = `${Math.max(2, Math.min(100, utilPercent))}%`;
      util.appendChild(fill);
      body.appendChild(util);
    }
    card.appendChild(body);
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
    const row = el("div", "disk");
    const dialEl = dial(disk.usage, tone(disk.usage), `${disk.usage}%`);
    dialEl.classList.add("disk-dial");
    dialEl.querySelector(".dial-read")?.classList.add("disk-dial-read");
    row.appendChild(dialEl);

    const body = el("div", "disk-body");
    const head = el("div", "row-head");
    const name = el("div", "row-name");
    name.appendChild(el("span", "row-title", disk.label));
    name.appendChild(el("span", "row-sub", disk.mount));
    head.appendChild(name);
    body.appendChild(head);
    body.appendChild(el("div", "row-foot", `${formatBytes(disk.used)} 已用 · ${formatBytes(disk.available)} 可用 · 共 ${formatBytes(disk.total)}`));
    row.appendChild(body);
    return row;
  }));
}

function renderNetwork(network, samples) {
  ui.netRx.textContent = formatRate(network.rxRate);
  ui.netTx.textContent = formatRate(network.txRate);

  // Prefer the backend's own history (it starts filling as soon as the service
  // polls, before this page loaded); fall back to accumulating here.
  const fromServer = (samples ?? []).filter(sample => typeof sample.netRx === "number");
  if (fromServer.length >= 2) {
    netHistory.rx = fromServer.map(sample => sample.netRx);
    netHistory.tx = fromServer.map(sample => sample.netTx ?? 0);
    if (netHistory.rx.length > NET_LIMIT) {
      netHistory.rx = netHistory.rx.slice(-NET_LIMIT);
      netHistory.tx = netHistory.tx.slice(-NET_LIMIT);
    }
  } else {
    netHistory.rx.push(network.rxRate ?? 0);
    netHistory.tx.push(network.txRate ?? 0);
    if (netHistory.rx.length > NET_LIMIT) netHistory.rx.shift();
    if (netHistory.tx.length > NET_LIMIT) netHistory.tx.shift();
  }
  const peak = Math.max(1024, ...netHistory.rx, ...netHistory.tx);
  const width = 600;
  const height = 80;
  const down = curve(netHistory.rx, width, height, { max: peak });
  const up = curve(netHistory.tx, width, height, { max: peak });
  ui.netDownLine.setAttribute("d", down ? down.line : "");
  ui.netDownArea.setAttribute("d", down ? down.area : "");
  ui.netUpLine.setAttribute("d", up ? up.line : "");

  const interfaces = network.interfaces ?? [];
  ui.netDetail.textContent = `${interfaces.length} 个接口`;
  if (!interfaces.length) {
    ui.netList.replaceChildren(el("p", "placeholder", "没有活动的网络接口。"));
    return;
  }
  ui.netList.replaceChildren(...interfaces.slice(0, 4).map((entry) => {
    const row = el("div", "row row-net");
    const head = el("div", "row-head");
    const name = el("div", "row-name");
    name.appendChild(el("span", "row-title", entry.name));
    name.appendChild(el("span", "row-sub", entry.address ?? "—"));
    head.appendChild(name);
    head.appendChild(el("span", "mono row-stat", `${formatRate(entry.rxRate)} ↓ · ${formatRate(entry.txRate)} ↑`));
    row.appendChild(head);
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
  ui.coresLabel.textContent = snapshot.load.map(value => value.toFixed(2)).join(" / ");
  setRing(ui.cpuRing, snapshot.cpu.usage);
  renderCores(snapshot.cpu.perCore);
  renderHistory(snapshot.history ?? []);
  renderMemory(snapshot.memory);
  renderGpu(snapshot.gpu ?? []);
  renderDisks(snapshot.disks ?? []);
  renderNetwork(snapshot.network, snapshot.history ?? []);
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

// The app keeps opened panels mounted while another panel or the list is on
// screen, so `document.hidden` alone is not enough: `futurePanel.active` (and
// `futurepanel:visibilitychange`) says whether this page is actually visible.
function panelActive() {
  return !document.hidden && !(window.futurePanel && window.futurePanel.active === false);
}

tick();
setInterval(() => {
  if (!panelActive()) return;
  tick();
}, POLL_MS);
document.addEventListener("visibilitychange", () => {
  if (panelActive()) tick();
});
window.addEventListener("futurepanel:visibilitychange", () => {
  if (panelActive()) tick();
});
