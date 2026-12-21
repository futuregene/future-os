import type { Root } from "react-dom/client";
import type { AppCommit, RollbackReport } from "./appsClient";
// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "../../i18n";
import { AppHistoryDialog } from "./AppHistoryDialog";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

const COMMITS: AppCommit[] = [
  {
    sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    shortSha: "bbbbbbb",
    time: "2026-12-20T10:30:00Z",
    author: "FutureOS",
    subject: "app(demo): v2",
    body: "",
  },
  {
    sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    shortSha: "aaaaaaa",
    time: "2026-12-19T09:15:00Z",
    author: "FutureOS",
    subject: "Create app",
    body: "",
  },
  {
    sha: "cccccccccccccccccccccccccccccccccccccccc",
    shortSha: "ccccccc",
    time: "2026-12-18T08:00:00Z",
    author: "FutureOS",
    subject: "app(demo): older",
    body: "",
  },
];

function reportFor(commit: AppCommit): RollbackReport {
  return {
    appId: "demo",
    target: commit.sha,
    targetShort: commit.shortSha,
    targetSubject: commit.subject,
    targetTime: commit.time,
    current: COMMITS[0]!.sha,
    commit: "dddddddddddddddddddddddddddddddddddddddd",
    files: [{ path: "demo/index.html", status: "modified" }],
    applied: true,
  };
}

let root: Root;
let container: HTMLDivElement;

beforeEach(async () => {
  await i18n.changeLanguage("en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
});

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function click(element: HTMLElement) {
  await act(async () => {
    element.click();
    await Promise.resolve();
  });
}

function buttonByText(label: string): HTMLButtonElement {
  const button = [...container.querySelectorAll<HTMLButtonElement>("button")]
    .find(node => node.textContent?.trim() === label);
  if (!button)
    throw new Error(`no button labelled ${label}`);
  return button;
}

function makeAdapter(overrides: Partial<{
  load: (id: string, limit?: number) => Promise<AppCommit[]>;
  rollback: (id: string, commit: string, apply?: boolean) => Promise<RollbackReport>;
}> = {}) {
  return {
    load: vi.fn(overrides.load ?? (async () => COMMITS)),
    rollback: vi.fn(overrides.rollback ?? (async (_id: string, sha: string) => reportFor(
      COMMITS.find(commit => commit.sha === sha) ?? COMMITS[0]!,
    ))),
  };
}

async function render(adapter: ReturnType<typeof makeAdapter>, onRolledBack = vi.fn()) {
  act(() => root.render(
    <AppHistoryDialog
      adapter={adapter}
      app={{ id: "demo", title: "Demo" }}
      onClose={vi.fn()}
      onRolledBack={onRolledBack}
      open
    />,
  ));
  await flush();
  return onRolledBack;
}

describe("app history dialog", () => {
  it("lists commits with summary and time, with previous and per-row rollback actions", async () => {
    const adapter = makeAdapter();
    await render(adapter);

    expect(adapter.load).toHaveBeenCalledWith("demo");
    const rows = [...container.querySelectorAll("[data-testid='app-history-commit']")];
    expect(rows).toHaveLength(3);
    expect(rows[0]!.textContent).toContain("app(demo): v2");
    expect(rows[0]!.textContent).toContain("bbbbbbb");
    expect(rows[0]!.textContent).toContain("Latest");
    expect(rows[0]!.textContent).toContain("2026");
    expect(rows[1]!.textContent).toContain("Create app");
    expect(container.querySelector("[data-testid='app-history-previous']")).not.toBeNull();
    expect(container.querySelector("[data-testid='app-history-rollback-bbbbbbb']")).toBeNull();
    expect(container.querySelector("[data-testid='app-history-rollback-aaaaaaa']")).not.toBeNull();
  });

  it("says so when the app has no history yet", async () => {
    const adapter = makeAdapter({ load: async () => [] });
    await render(adapter);
    expect(container.querySelector("[data-testid='app-history-empty']")?.textContent)
      .toContain("No commits");
  });

  it("shows a load failure and retries it", async () => {
    let calls = 0;
    const adapter = makeAdapter({
      load: async () => {
        calls += 1;
        if (calls === 1)
          throw new Error("not a Git repository");
        return COMMITS;
      },
    });
    await render(adapter);
    expect(container.querySelector("[data-testid='app-history-load-error']")?.textContent)
      .toContain("not a Git repository");

    await click(buttonByText("Retry"));
    await flush();
    expect(container.querySelectorAll("[data-testid='app-history-commit']")).toHaveLength(3);
    expect(adapter.load).toHaveBeenCalledTimes(2);
  });

  it("confirms a previous-version rollback, refreshes the history and reloads the app", async () => {
    const adapter = makeAdapter();
    const onRolledBack = await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    expect(container.querySelector("[data-testid='app-history-confirm']")?.textContent)
      .toContain("aaaaaaa");
    expect(container.querySelector("[data-testid='app-history-confirm']")?.textContent)
      .toContain("Create app");
    expect(adapter.rollback).not.toHaveBeenCalled();

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flush();

    expect(adapter.rollback).toHaveBeenCalledWith("demo", COMMITS[1]!.sha, true);
    expect(adapter.load).toHaveBeenCalledTimes(2);
    expect(container.querySelector("[data-testid='app-history-success']")?.textContent)
      .toContain("aaaaaaa");
    expect(onRolledBack).toHaveBeenCalledTimes(1);
    expect(onRolledBack.mock.calls[0]![0]).toMatchObject({ applied: true, targetShort: "aaaaaaa" });
    expect(container.querySelector("[data-testid='app-history-confirm']")).toBeNull();
  });

  it("rolls back a selected older version from its row", async () => {
    const adapter = makeAdapter();
    const onRolledBack = await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-rollback-ccccccc']")!);
    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flush();

    expect(adapter.rollback).toHaveBeenCalledWith("demo", COMMITS[2]!.sha, true);
    expect(onRolledBack).toHaveBeenCalledTimes(1);
  });

  it("cancels a confirmation without touching the repository", async () => {
    const adapter = makeAdapter();
    await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await click(buttonByText("Cancel"));

    expect(container.querySelector("[data-testid='app-history-confirm']")).toBeNull();
    expect(container.querySelectorAll("[data-testid='app-history-commit']")).toHaveLength(3);
    expect(adapter.rollback).not.toHaveBeenCalled();
  });

  it("keeps the confirmation open with the failure when rollback fails", async () => {
    const adapter = makeAdapter({
      rollback: async () => {
        throw new Error("app demo has uncommitted changes");
      },
    });
    const onRolledBack = await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flush();

    expect(container.querySelector("[data-testid='app-history-confirm']")).not.toBeNull();
    expect(container.querySelector("[data-testid='app-history-rollback-error']")?.textContent)
      .toContain("uncommitted changes");
    expect(onRolledBack).not.toHaveBeenCalled();
  });
});
