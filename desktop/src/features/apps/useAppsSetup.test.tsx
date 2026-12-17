import type { AppsSetupStatus } from "./appsClient";
// @vitest-environment jsdom
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { flushAsync, renderHook } from "../../test/renderHook";
import { useAppsSetup } from "./useAppsSetup";

const applyAppsEnabled = vi.fn<(enabled: boolean) => Promise<AppsSetupStatus>>();
const appsSetupStatus = vi.fn<(enabled: boolean) => Promise<AppsSetupStatus>>();
vi.mock("./appsClient", () => ({
  applyAppsEnabled: (enabled: boolean) => applyAppsEnabled(enabled),
  appsSetupStatus: (enabled: boolean) => appsSetupStatus(enabled),
}));

function status(enabled: boolean, runtime = true): AppsSetupStatus {
  return {
    enabled,
    runtime: runtime ? { kind: "node", program: "node", version: "26.3.0" } : null,
    runtimeError: runtime ? null : "No Node.js 22.6+ or Bun found",
    skillInstalled: enabled,
    apps: enabled ? 2 : 0,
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
  applyAppsEnabled.mockReset();
  appsSetupStatus.mockReset();
});

describe("useAppsSetup", () => {
  it("reconciles the disk once on launch without starting the setup conversation", async () => {
    applyAppsEnabled.mockResolvedValue(status(true, false));
    const onNeedsRuntime = vi.fn();
    const onApplied = vi.fn();
    const hook = renderHook(() => useAppsSetup({
      enabled: true,
      ready: true,
      onApplied,
      onNeedsRuntime,
    }));
    await flushAsync();
    expect(applyAppsEnabled).toHaveBeenCalledTimes(1);
    expect(applyAppsEnabled).toHaveBeenCalledWith(true);
    expect(hook.current.status?.enabled).toBe(true);
    expect(hook.current.status?.runtime).toBeNull();
    expect(onApplied).toHaveBeenCalledTimes(1);
    expect(onNeedsRuntime).not.toHaveBeenCalled();
    expect(hook.current.busy).toBe(false);
    hook.unmount();
  });

  it("asks for the setup conversation only when the user turns apps on without a runtime", async () => {
    applyAppsEnabled.mockResolvedValue(status(false));
    const onNeedsRuntime = vi.fn(async () => {});
    let enabled = false;
    const hook = renderHook(() => useAppsSetup({
      enabled,
      ready: true,
      onNeedsRuntime,
    }));
    await flushAsync();
    expect(applyAppsEnabled).toHaveBeenCalledWith(false);
    expect(onNeedsRuntime).not.toHaveBeenCalled();

    applyAppsEnabled.mockResolvedValue(status(true, false));
    enabled = true;
    hook.rerender();
    await flushAsync();
    expect(applyAppsEnabled).toHaveBeenLastCalledWith(true);
    expect(onNeedsRuntime).toHaveBeenCalledTimes(1);
    hook.unmount();
  });

  it("keeps an apply in flight and applies the latest toggle after it", async () => {
    applyAppsEnabled.mockResolvedValue(status(false));
    let enabled = false;
    const hook = renderHook(() => useAppsSetup({ enabled, ready: true }));
    await flushAsync();
    applyAppsEnabled.mockClear();

    const turningOn = deferred<AppsSetupStatus>();
    const turningOff = deferred<AppsSetupStatus>();
    applyAppsEnabled.mockImplementation(next => (next ? turningOn.promise : turningOff.promise));

    enabled = true;
    hook.rerender();
    await act(async () => {
      await Promise.resolve();
    });
    expect(applyAppsEnabled).toHaveBeenCalledTimes(1);
    expect(applyAppsEnabled).toHaveBeenLastCalledWith(true);

    // The user flips the switch back while the first apply is still running:
    // the off state must not be dropped on the floor.
    enabled = false;
    hook.rerender();
    await act(async () => {
      await Promise.resolve();
    });
    expect(applyAppsEnabled).toHaveBeenCalledTimes(1);

    await act(async () => {
      turningOn.resolve(status(true));
      await Promise.resolve();
    });
    await act(async () => {
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(applyAppsEnabled).toHaveBeenCalledTimes(2);
    expect(applyAppsEnabled).toHaveBeenLastCalledWith(false);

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
    applyAppsEnabled.mockRejectedValue(new Error("disk is read-only"));
    const hook = renderHook(() => useAppsSetup({ enabled: true, ready: true }));
    await flushAsync();
    expect(hook.current.error).toBe("disk is read-only");
    expect(hook.current.busy).toBe(false);

    appsSetupStatus.mockResolvedValue(status(true));
    act(() => hook.current.recheck());
    await flushAsync();
    expect(appsSetupStatus).toHaveBeenCalledWith(true);
    expect(hook.current.status?.enabled).toBe(true);
    expect(hook.current.error).toBeNull();
    hook.unmount();
  });
});
