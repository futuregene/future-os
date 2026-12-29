import type { Root } from "react-dom/client";
import type { AppCommit, RollbackChange, RollbackReport } from "./appsClient";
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

const PREVIEW_FILES: RollbackChange[] = [
  { path: "demo/index.html", status: "modified" },
  { path: "demo/notes.md", status: "added" },
  { path: "demo/old.css", status: "deleted" },
];

function reportFor(commit: AppCommit, apply: boolean): RollbackReport {
  return {
    appId: "demo",
    target: commit.sha,
    targetShort: commit.shortSha,
    targetSubject: commit.subject,
    targetTime: commit.time,
    current: COMMITS[0]!.sha,
    commit: apply ? "dddddddddddddddddddddddddddddddddddddddd" : null,
    files: PREVIEW_FILES,
    applied: apply,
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
    for (let index = 0; index < 6; index += 1)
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
  preview: (id: string, commit: string) => Promise<string>;
}> = {}) {
  return {
    load: vi.fn(overrides.load ?? (async () => COMMITS)),
    rollback: vi.fn(overrides.rollback ?? (async (_id: string, sha: string, apply = true) => reportFor(
      COMMITS.find(commit => commit.sha === sha) ?? COMMITS[0]!,
      apply,
    ))),
    preview: overrides.preview ? vi.fn(overrides.preview) : undefined,
  };
}

type RolledBack = ReturnType<typeof vi.fn<(report: RollbackReport) => void>>;

async function render(
  adapter: ReturnType<typeof makeAdapter>,
  options: { onRolledBack?: RolledBack; startWithPrevious?: boolean } = {},
): Promise<RolledBack> {
  const onRolledBack = options.onRolledBack ?? vi.fn<(report: RollbackReport) => void>();
  act(() => root.render(
    <AppHistoryDialog
      adapter={adapter}
      app={{ id: "demo", title: "Demo" }}
      onClose={vi.fn()}
      onRolledBack={onRolledBack}
      open
      startWithPrevious={options.startWithPrevious}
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

  it("previews the changed files with a dry run before applying a previous-version rollback", async () => {
    const adapter = makeAdapter();
    const onRolledBack = await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await flush();

    expect(adapter.rollback).toHaveBeenCalledWith("demo", COMMITS[1]!.sha, false);
    expect(adapter.rollback).toHaveBeenCalledTimes(1);
    expect(container.querySelector("[data-testid='app-history-confirm']")?.textContent)
      .toContain("aaaaaaa");
    expect(container.querySelector("[data-testid='app-history-confirm']")?.textContent)
      .toContain("Create app");
    const preview = container.querySelector("[data-testid='app-history-preview']");
    expect(preview?.textContent).toContain("3 file(s) will change");
    expect(preview?.textContent).toContain("added 1, modified 1, deleted 1");
    const files = [...container.querySelectorAll<HTMLElement>("[data-testid='app-history-preview-file']")];
    expect(files).toHaveLength(3);
    expect(files.map(file => file.getAttribute("data-status")))
      .toEqual(["modified", "added", "deleted"]);
    expect(files[0]!.textContent).toContain("Modified");
    expect(files[0]!.textContent).toContain("demo/index.html");
    expect(files[1]!.textContent).toContain("Added");
    expect(files[2]!.textContent).toContain("Deleted");
    expect(onRolledBack).not.toHaveBeenCalled();

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flush();

    expect(adapter.rollback).toHaveBeenNthCalledWith(2, "demo", COMMITS[1]!.sha, true);
    expect(adapter.load).toHaveBeenCalledTimes(2);
    expect(container.querySelector("[data-testid='app-history-success']")?.textContent)
      .toContain("aaaaaaa");
    expect(onRolledBack).toHaveBeenCalledTimes(1);
    expect(onRolledBack.mock.calls[0]![0]).toMatchObject({ applied: true, targetShort: "aaaaaaa" });
    expect(container.querySelector("[data-testid='app-history-confirm']")).toBeNull();
  });

  it("rolls back a selected older version from its row after previewing", async () => {
    const adapter = makeAdapter();
    const onRolledBack = await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-rollback-ccccccc']")!);
    await flush();
    expect(adapter.rollback).toHaveBeenCalledWith("demo", COMMITS[2]!.sha, false);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flush();

    expect(adapter.rollback).toHaveBeenLastCalledWith("demo", COMMITS[2]!.sha, true);
    expect(onRolledBack).toHaveBeenCalledTimes(1);
  });

  it("cancels a confirmation without applying or touching the repository", async () => {
    const adapter = makeAdapter();
    await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await flush();
    await click(buttonByText("Cancel"));

    expect(container.querySelector("[data-testid='app-history-confirm']")).toBeNull();
    expect(container.querySelectorAll("[data-testid='app-history-commit']")).toHaveLength(3);
    expect(adapter.rollback).not.toHaveBeenCalledWith("demo", expect.any(String), true);
  });

  it("ignores a late preview result after the confirmation was cancelled", async () => {
    let resolvePreview!: (report: RollbackReport) => void;
    const preview = new Promise<RollbackReport>((resolve) => {
      resolvePreview = resolve;
    });
    const adapter = makeAdapter({
      rollback: async (_id, sha, apply = true) => apply
        ? reportFor(COMMITS[1]!, true)
        : preview.then(() => reportFor(COMMITS.find(commit => commit.sha === sha)!, false)),
    });
    await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await click(buttonByText("Cancel"));
    await act(async () => {
      resolvePreview(reportFor(COMMITS[1]!, false));
      await Promise.resolve();
      await Promise.resolve();
    });

    expect(container.querySelector("[data-testid='app-history-confirm']")).toBeNull();
    expect(container.querySelectorAll("[data-testid='app-history-commit']")).toHaveLength(3);
    expect(adapter.rollback).not.toHaveBeenCalledWith("demo", expect.any(String), true);
  });

  it("shows a preview failure with retry and keeps confirmation disabled until it succeeds", async () => {
    let previews = 0;
    const adapter = makeAdapter({
      rollback: async (_id, sha, apply = true) => {
        if (!apply) {
          previews += 1;
          if (previews === 1)
            throw new Error("app demo has uncommitted changes");
        }
        return reportFor(COMMITS.find(commit => commit.sha === sha)!, apply);
      },
    });
    await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await flush();

    expect(container.querySelector("[data-testid='app-history-preview-error']")?.textContent)
      .toContain("uncommitted changes");
    expect(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")?.disabled)
      .toBe(true);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-preview-retry']")!);
    await flush();

    expect(previews).toBe(2);
    expect(container.querySelector("[data-testid='app-history-preview-error']")).toBeNull();
    expect(container.querySelector("[data-testid='app-history-preview-files']")).not.toBeNull();
    expect(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")?.disabled)
      .toBe(false);
  });

  it("keeps the preview and allows retrying when applying the rollback fails", async () => {
    let applies = 0;
    const adapter = makeAdapter({
      rollback: async (_id, sha, apply = true) => {
        if (apply) {
          applies += 1;
          if (applies === 1)
            throw new Error("working tree is dirty");
        }
        return reportFor(COMMITS.find(commit => commit.sha === sha)!, apply);
      },
    });
    const onRolledBack = await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await flush();
    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flush();

    expect(container.querySelector("[data-testid='app-history-confirm']")).not.toBeNull();
    expect(container.querySelector("[data-testid='app-history-rollback-error']")?.textContent)
      .toContain("working tree is dirty");
    expect(container.querySelectorAll("[data-testid='app-history-preview-file']")).toHaveLength(3);
    expect(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")?.disabled)
      .toBe(false);
    expect(onRolledBack).not.toHaveBeenCalled();

    // Retrying applies again without re-running the dry run.
    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    await flush();

    expect(applies).toBe(2);
    expect(adapter.rollback.mock.calls.filter(([, , apply]) => apply === false)).toHaveLength(1);
    expect(onRolledBack).toHaveBeenCalledTimes(1);
    expect(container.querySelector("[data-testid='app-history-success']")?.textContent)
      .toContain("aaaaaaa");
  });

  it("disables the confirm action while a rollback is applying", async () => {
    let resolveApply!: (report: RollbackReport) => void;
    const applyPromise = new Promise<RollbackReport>((resolve) => {
      resolveApply = resolve;
    });
    const adapter = makeAdapter({
      rollback: async (_id, sha, apply = true) => apply
        ? applyPromise
        : reportFor(COMMITS.find(commit => commit.sha === sha)!, false),
    });
    const onRolledBack = await render(adapter);

    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await flush();
    const confirm = container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!;
    await click(confirm);

    expect(confirm.disabled).toBe(true);
    expect(confirm.textContent).toContain("Rolling back");
    expect(buttonByText("Cancel").disabled).toBe(true);
    // A duplicate click while busy must not start a second apply.
    await click(confirm);
    expect(adapter.rollback.mock.calls.filter(([, , apply]) => apply === true)).toHaveLength(1);

    await act(async () => {
      resolveApply(reportFor(COMMITS[1]!, true));
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(onRolledBack).toHaveBeenCalledTimes(1);
  });

  it("opens straight into the previous-version preview for undo and does not repeat after cancel", async () => {
    const adapter = makeAdapter();
    await render(adapter, { startWithPrevious: true });

    expect(adapter.rollback).toHaveBeenCalledWith("demo", COMMITS[1]!.sha, false);
    expect(adapter.rollback).toHaveBeenCalledTimes(1);
    expect(container.querySelector("[data-testid='app-history-confirm']")).not.toBeNull();

    await click(buttonByText("Cancel"));
    await flush();
    expect(container.querySelector("[data-testid='app-history-confirm']")).toBeNull();
    expect(container.querySelectorAll("[data-testid='app-history-commit']")).toHaveLength(3);
    // Cancelling returns to the list without automatically re-opening the preview.
    expect(adapter.rollback).toHaveBeenCalledTimes(1);
  });

  it("waits for fresh history before choosing the previous version on reopen", async () => {
    const adapter = makeAdapter();
    adapter.load.mockResolvedValueOnce(COMMITS.slice(1));
    await render(adapter);
    act(() => root.render(
      <AppHistoryDialog adapter={adapter} app={{ id: "demo", title: "Demo" }} open={false} onClose={vi.fn()} />,
    ));
    let finish!: (commits: AppCommit[]) => void;
    adapter.load.mockReturnValueOnce(new Promise((resolve) => {
      finish = resolve;
    }));
    await render(adapter, { startWithPrevious: true });
    expect(adapter.rollback).not.toHaveBeenCalled();
    await act(async () => finish(COMMITS));
    expect(adapter.rollback).toHaveBeenCalledWith("demo", COMMITS[1]!.sha, false);
    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-confirm-button']")!);
    expect(adapter.rollback).toHaveBeenLastCalledWith("demo", COMMITS[1]!.sha, true);
  });

  it("keeps the history list when opening for undo on an app with a single commit", async () => {
    const adapter = makeAdapter({ load: async () => [COMMITS[0]!] });
    await render(adapter, { startWithPrevious: true });

    expect(adapter.rollback).not.toHaveBeenCalled();
    expect(container.querySelectorAll("[data-testid='app-history-commit']")).toHaveLength(1);
    expect(container.querySelector("[data-testid='app-history-previous']")).toBeNull();
  });

  it("loads the current and target documents side by side for a rollback preview", async () => {
    const adapter = makeAdapter({
      preview: async (_id, sha) => `<h1>${sha.slice(0, 1)}</h1>`,
    });
    await render(adapter);
    await click(container.querySelector<HTMLButtonElement>("[data-testid='app-history-previous']")!);
    await flush();
    expect(adapter.preview).toHaveBeenCalledWith("demo", COMMITS[0]!.sha);
    expect(adapter.preview).toHaveBeenCalledWith("demo", COMMITS[1]!.sha);
    const current = container.querySelector<HTMLIFrameElement>("[data-testid='app-history-live-current']")!;
    const target = container.querySelector<HTMLIFrameElement>("[data-testid='app-history-live-target']")!;
    expect(current.getAttribute("sandbox")).toBe("allow-scripts");
    expect(current.srcdoc).toContain("<h1>b</h1>");
    expect(target.srcdoc).toContain("<h1>a</h1>");
  });
});
