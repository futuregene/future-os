import type { PanelsSetupStatus } from "./panelsClient";
// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { flushAsync, renderHook } from "../../test/renderHook";
import { usePanelsSetup } from "./usePanelsSetup";

const applyPanelsEnabled = vi.fn<(enabled: boolean) => Promise<PanelsSetupStatus>>();
const panelsSetupStatus = vi.fn<(enabled: boolean) => Promise<PanelsSetupStatus>>();
vi.mock("./panelsClient", () => ({
  applyPanelsEnabled: (enabled: boolean) => applyPanelsEnabled(enabled),
  panelsSetupStatus: (enabled: boolean) => panelsSetupStatus(enabled),
}));

function status(enabled: boolean, runtime = true): PanelsSetupStatus {
  return {
    enabled,
    runtime: runtime ? { kind: "node", program: "node", version: "26.3.0" } : null,
    runtimeError: runtime ? null : "No Node.js 22.6+ or Bun found",
    skillInstalled: enabled,
    panels: enabled ? 2 : 0,
    defaultsInstalled: enabled ? ["system-monitor", "token-usage"] : [],
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

beforeEach(() => {
  applyPanelsEnabled.mockReset();
  panelsSetupStatus.mockReset();
});

describe("usePanelsSetup", () => {
  it("reconciles the disk once on launch without starting the setup conversation", async () => {
    applyPanelsEnabled.mockResolvedValue(status(true, false));
    const onNeedsRuntime = vi.fn();
    const onApplied = vi.fn();
    const hook = renderHook(() => usePanelsSetup({
      enabled: true,
      ready: true,
      onApplied,
      onNeedsRuntime,
    }));
    await flushAsync();
    expect(applyPanelsEnabled).toHaveBeenCalledTimes(1);
    expect(applyPanelsEnabled).toHaveBeenCalledWith(true);
    expect(hook.current.status?.enabled).toBe(true);
    expect(hook.current.status?.runtime).toBeNull();
    expect(onApplied).toHaveBeenCalledTimes(1);
    expect(onNeedsRuntime).not.toHaveBeenCalled();
    expect(hook.current.busy).toBe(false);
    hook.unmount();
  });

  it("asks for the setup conversation only when the user turns panels on without a runtime", async () => {
    applyPanelsEnabled.mockResolvedValue(status(false));
    const onNeedsRuntime = vi.fn(async () => {});
    let enabled = false;
    const hook = renderHook(() => usePanelsSetup({
      enabled,
      ready: true,
      onNeedsRuntime,
    }));
    await flushAsync();
    expect(applyPanelsEnabled).toHaveBeenCalledWith(false);
    expect(onNeedsRuntime).not.toHaveBeenCalled();

    applyPanelsEnabled.mockResolvedValue(status(true, false));
    enabled = true;
    hook.rerender();
    await flushAsync();
    expect(applyPanelsEnabled).toHaveBeenLastCalledWith(true);
    expect(onNeedsRuntime).toHaveBeenCalledTimes(1);
    hook.unmount();
  });

  it("keeps an apply in flight and applies the latest toggle after it", async () => {
    applyPanelsEnabled.mockResolvedValue(status(false));
    let enabled = false;
    const hook = renderHook(() => usePanelsSetup({ enabled, ready: true }));
    await flushAsync();
    applyPanelsEnabled.mockClear();

    const turningOn = deferred<PanelsSetupStatus>();
    const turningOff = deferred<PanelsSetupStatus>();
    applyPanelsEnabled.mockImplementation(next => (next ? turningOn.promise : turningOff.promise));

    enabled = true;
    hook.rerender();
    await act(async () => {
      await Promise.resolve();
    });
    expect(applyPanelsEnabled).toHaveBeenCalledTimes(1);
    expect(applyPanelsEnabled).toHaveBeenLastCalledWith(true);

    // The user flips the switch back while the first apply is still running:
    // the off state must not be dropped on the floor.
    enabled = false;
    hook.rerender();
    await act(async () => {
      await Promise.resolve();
    });
    expect(applyPanelsEnabled).toHaveBeenCalledTimes(1);

    await act(async () => {
      turningOn.resolve(status(true));
      await Promise.resolve();
    });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(applyPanelsEnabled).toHaveBeenCalledTimes(2);
    expect(applyPanelsEnabled).toHaveBeenLastCalledWith(false);

    await act(async () => {
      turningOff.resolve(status(false));
      await Promise.resolve();
    });
    await flushAsync();
    expect(hook.current.status?.enabled).toBe(false);
    expect(hook.current.busy).toBe(false);
    hook.unmount();
  });

  it("rechecks the disk on demand and reports apply failures", async () => {
    applyPanelsEnabled.mockRejectedValue(new Error("disk is read-only"));
    const hook = renderHook(() => usePanelsSetup({ enabled: true, ready: true }));
    await flushAsync();
    expect(hook.current.error).toBe("disk is read-only");
    expect(hook.current.busy).toBe(false);

    panelsSetupStatus.mockResolvedValue(status(true));
    act(() => hook.current.recheck());
    await flushAsync();
    expect(panelsSetupStatus).toHaveBeenCalledWith(true);
    expect(hook.current.status?.enabled).toBe(true);
    expect(hook.current.error).toBeNull();
    hook.unmount();
  });
});
