/// <reference types="vitest/config" />
import type { Plugin } from "vite";
import { fileURLToPath } from "node:url";
import path from "node:path";
import { defineConfig } from "vite";
import base from "../../../desktop/vite.config.ts";

const lifecycleDir = path.dirname(fileURLToPath(import.meta.url));
const mainRepoRoot = path.resolve(lifecycleDir, "../../../../..");
const worktreeRoot = path.resolve(lifecycleDir, "../../..");

/**
 * Measurement-only Vite config for the 10× memory lifecycle experiment.
 *
 * It reuses the real desktop config and adds a small probe without touching
 * product source: the probe exposes the bounded app-side caches (thread message
 * snapshot cache + Markdown parse cache) on `globalThis`, counts mounted
 * message rows / DOM nodes / live Markdown workers, and POSTs one sample per
 * second to the local collector started by `measure_lifecycle.py`.
 */

function probeScript(collectorUrl: string): string {
  return `
(function () {
  var created = 0, live = 0;
  var workerLog = [];
  var NativeWorker = window.Worker;
  if (NativeWorker) {
    var WrappedWorker = function (url, opts) {
      created += 1;
      live += 1;
      var worker = new NativeWorker(url, opts);
      var info = {
        url: String(url),
        createdAt: Date.now() / 1000,
        terminated: false,
      };
      workerLog.push(info);
      if (workerLog.length > 32) workerLog.shift();
      var originalTerminate = worker.terminate.bind(worker);
      var done = false;
      worker.terminate = function () {
        if (!done) { done = true; live -= 1; info.terminated = true; info.terminatedAt = Date.now() / 1000; }
        return originalTerminate();
      };
      worker.addEventListener("error", function () {
        if (!done) { done = true; live -= 1; info.terminated = true; info.terminatedAt = Date.now() / 1000; }
      });
      return worker;
    };
    WrappedWorker.prototype = NativeWorker.prototype;
    window.Worker = WrappedWorker;
  }
  var url = ${JSON.stringify(collectorUrl)};
  function scrollInfo() {
    var el = document.querySelector("[data-chat-scroll]");
    if (!el) return null;
    return {
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
      scrollTop: Math.round(el.scrollTop),
      overflowY: el.style.overflowY || getComputedStyle(el).overflowY,
      scrollBehavior: getComputedStyle(el).scrollBehavior,
    };
  }
  var rafTicks = 0;
  (function tick() { rafTicks += 1; requestAnimationFrame(tick); })();
  function snap() {
    var root = document.getElementById("root");
    return {
      t: Date.now() / 1000,
      rafTicks: rafTicks,
      visibility: document.visibilityState,
      hidden: document.hidden,
      hasFocus: document.hasFocus(),
      domNodes: document.querySelectorAll("*").length,
      messageRows: document.querySelectorAll("[data-message-id]").length,
      virtualGroups: document.querySelectorAll("[data-virtual-group]").length,
      virtualized: !!document.querySelector('[data-virtualized="true"]'),
      workersCreated: created,
      workersLive: live,
      liveWorkers: workerLog.filter(function (w) { return !w.terminated; }).map(function (w) {
        return { url: w.url, ageSec: Math.round((Date.now() / 1000 - w.createdAt) * 10) / 10 };
      }),
      scroll: scrollInfo(),
      threadCache: globalThis.__tenxThreadCacheStats ? globalThis.__tenxThreadCacheStats() : null,
      parseCache: globalThis.__tenxParseStats ? globalThis.__tenxParseStats() : null,
      localProcessCache: globalThis.__tenxLocalProcessStats ? globalThis.__tenxLocalProcessStats() : null,
      heap: (window.performance && performance.memory)
        ? {
            used: performance.memory.usedJSHeapSize,
            total: performance.memory.totalJSHeapSize,
            limit: performance.memory.jsHeapSizeLimit,
          }
        : null,
      title: document.title,
      rootChildren: root ? root.children.length : -1,
      bodyText: document.body ? (document.body.innerText || "").slice(0, 300) : "",
    };
  }
  function report(payload) {
    try {
      var body = JSON.stringify(payload);
      if (navigator.sendBeacon) {
        navigator.sendBeacon(url, new Blob([body], { type: "text/plain" }));
      } else {
        fetch(url, { method: "POST", mode: "no-cors", body: body });
      }
    } catch (e) {}
  }
  window.addEventListener("error", function (event) {
    report({ t: Date.now() / 1000, probeError: String(event.message || "") + " @ " + String(event.filename || "") + ":" + String(event.lineno || "") });
  });
  window.addEventListener("unhandledrejection", function (event) {
    report({ t: Date.now() / 1000, probeRejection: String((event.reason && (event.reason.stack || event.reason.message)) || event.reason) });
  });
  function send() {
    report(snap());
  }
  window.__tenxProbeOnce = send;
  setInterval(send, 500);

  // Optional in-page command channel: when the desktop window is locked or
  // otherwise inaccessible through AX, the wrapper can drive the same sidebar
  // clicks and scroll batches from inside the real WebView.
  var nextUrl = url.replace(/\\/probe$/, "/next");
  var resultUrl = url.replace(/\\/probe$/, "/cmd-result");
  function sleep(ms) { return new Promise(function (resolve) { setTimeout(resolve, ms); }); }
  function hasText(needle) {
    return !!(document.body && (document.body.innerText || "").indexOf(needle) >= 0);
  }
  function clickText(title) {
    var buttons = Array.prototype.slice.call(document.querySelectorAll("button"));
    function labelOf(button) {
      return (button.getAttribute("aria-label") || button.getAttribute("title") || button.innerText || button.textContent || "").trim();
    }
    var matches = buttons.filter(function (button) {
      var label = labelOf(button);
      return label === title || label.indexOf(title) >= 0;
    });
    matches.sort(function (a, b) {
      var aExact = labelOf(a) === title ? 0 : 1;
      var bExact = labelOf(b) === title ? 0 : 1;
      return aExact - bExact || labelOf(a).length - labelOf(b).length;
    });
    if (!matches.length) return { ok: false, error: "not found: " + title };
    matches[0].click();
    return { ok: true, title: title, clicked: labelOf(matches[0]).slice(0, 120) };
  }
  async function scrollUp(count, delta) {
    var el = document.querySelector("[data-chat-scroll]");
    if (!el) return { ok: false, error: "no chat scroll container" };
    var step = Math.abs(delta || 600);
    // Step one notch per animation frame so the real WebView paints each
    // intermediate position (like the native wheel path) instead of jumping
    // the whole burst in one task. Once the list is already pinned at
    // scrollTop 0, another scrollBy fires no scroll event, so replay the
    // product's upward wheel path (its onWheel listener starts the next
    // older-page load) for the remaining notches.
    var wheelEvents = 0;
    for (var i = 0; i < count; i++) {
      if (el.scrollTop > 0) {
        el.scrollBy(0, -step);
      } else {
        el.dispatchEvent(new WheelEvent("wheel", {
          deltaY: -step,
          deltaMode: 0,
          bubbles: true,
          cancelable: true,
        }));
        wheelEvents += 1;
      }
      await new Promise(function (resolve) { requestAnimationFrame(function () { resolve(); }); });
    }
    return {
      ok: true,
      count: count,
      delta: step,
      wheelEvents: wheelEvents,
      scrollTop: Math.round(el.scrollTop),
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
    };
  }
  async function exec(cmd) {
    if (cmd.type === "hasText") return hasText(cmd.needle);
    if (cmd.type === "clickText") return clickText(cmd.title);
    if (cmd.type === "scrollUp") return scrollUp(cmd.count, cmd.delta);
    if (cmd.type === "snapshot") return snap();
    return { ok: false, error: "unknown command" };
  }
  async function pollCommands() {
    for (;;) {
      try {
        var response = await fetch(nextUrl, { cache: "no-store" });
        if (response.status === 200) {
          var command = await response.json();
          if (command && command.cmd) {
            var result = await exec(command.cmd);
            await fetch(resultUrl, {
              method: "POST",
              headers: { "Content-Type": "text/plain" },
              body: JSON.stringify({ id: command.id, result: result }),
            });
            continue;
          }
        }
      } catch (e) {}
      await sleep(100);
    }
  }
  pollCommands();
})();
`;
}

function tenxLifecycleProbe(collectorUrl: string): Plugin {
  return {
    name: "tenx-lifecycle-probe",
    enforce: "post",
    transform(code: string, id: string) {
      const clean = id.split("?")[0] ?? id;
      if (clean.endsWith("/packages/markdown/src/parseFutureMarkdown.ts")) {
        return `${code}\n;globalThis.__tenxParseStats = () => ({ count: parseCache.size, bytes: parseCacheBytes, maxEntries: PARSE_CACHE_MAX, maxBytes: PARSE_CACHE_BYTES });\n`;
      }
      if (clean.endsWith("/desktop/src/features/agent/threadMessageCache.ts")) {
        return `${code}\n;globalThis.__tenxThreadCacheStats = () => ({ count: snapshots.size, bytes: cachedBytes, maxThreads: budget.maxThreads, maxBytes: budget.maxBytes, maxSingleBytes: budget.maxSingleBytes, snapshots: [...snapshots].map(([id, snapshot]) => ({ id, messages: snapshot.messages.length, bytes: snapshot.bytes, hasCursor: Boolean(snapshot.cursor) })) });\n`;
      }
      if (clean.endsWith("/desktop/src/features/agent/history/localProcess.ts")) {
        return `${code}\n;globalThis.__tenxLocalProcessStats = () => ({ count: cache.size, keys: [...cache.keys()] });\n`;
      }
      return null;
    },
    transformIndexHtml() {
      return [{
        tag: "script",
        attrs: { "data-tenx-lifecycle-probe": "1" },
        children: probeScript(collectorUrl),
        injectTo: "head-prepend",
      }];
    },
  };
}

const collectorUrl = process.env.TENX_PROBE_URL ?? "";
const basePlugins = Array.isArray(base.plugins) ? base.plugins : [];

const baseServer = base.server ?? {};

export default defineConfig({
  ...base,
  plugins: [...basePlugins, tenxLifecycleProbe(collectorUrl)],
  server: {
    ...baseServer,
    fs: {
      ...(baseServer.fs ?? {}),
      // Workspace packages resolve through the main repository's node_modules
      // symlinks; allow both roots like the default desktop dev server does.
      allow: [mainRepoRoot, worktreeRoot, ...(baseServer.fs?.allow ?? [])],
    },
  },
});
