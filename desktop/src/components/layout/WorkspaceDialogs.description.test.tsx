import type { WorkspaceDeleteScope, WorkspaceDeleteSummary } from "../../integrations/storage/threads";
import type { StoredWorkspace } from "../../integrations/storage/types";
// @vitest-environment jsdom
import type { WorkspaceDeleteDialogState } from "./hooks/useWorkspaceDialogs";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import i18n from "../../i18n";
import { WorkspaceDialogs } from "./WorkspaceDialogs";

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

/**
 * The delete confirmation's sentence is the backend's counts read out loud, and
 * the shelf and the workspace list answer different questions: a delete started
 * from the shelf never mentions the live conversations it leaves in the list,
 * and one started from the list never mentions the shelved conversations it
 * leaves on the shelf. Each count combination that reaches its own sentence is
 * checked here, because a wrong branch reads as a promise the delete does not
 * keep.
 */

const workspace: StoredWorkspace = {
  id: "w1",
  name: "Alpha",
  kind: "user",
  path: "/tmp/alpha",
  cleanupStatus: "active",
  createdAt: 0,
  updatedAt: 0,
};

function deleteState(
  scope: WorkspaceDeleteScope,
  summary: WorkspaceDeleteSummary,
): WorkspaceDeleteDialogState {
  return { workspace, scope, summary, error: null, submitting: false, loadingSummary: false };
}

function mountDelete(state: WorkspaceDeleteDialogState) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  act(() => root.render(createElement(WorkspaceDialogs, {
    deleteDialog: state,
    renameDialog: null,
    onConfirmDeleteWorkspace: () => {},
    onConfirmRenameWorkspace: () => {},
    setDeleteDialog: () => {},
    setRenameDialog: () => {},
  })));
  const dialog = [...container.querySelectorAll("[role=\"dialog\"]")]
    .find(node => node.textContent!.includes(i18n.t("layout:workspaceDialogs.deleteTitle")))!;
  return {
    text: () => dialog.textContent ?? "",
    unmount: () => {
      act(() => root.unmount());
      container.remove();
    },
  };
}

describe("workspace delete description", () => {
  it("keeps the live conversations out of a shelf delete that only spares them", () => {
    // Scope `archived`: the shelved ones go, the live ones were never in this
    // list. The sentence must name what survives, not what the other list holds.
    const view = mountDelete(deleteState("archived", {
      deletedThreads: 0,
      keptLiveThreads: 4,
      keptArchivedThreads: 0,
    }));
    expect(view.text()).toContain(
      i18n.t("layout:workspaceDialogs.deleteShelvedKeepsLiveDescription", { kept: 4 }),
    );
    view.unmount();
  });

  it("counts only the shelved conversations a shelf delete removes", () => {
    const view = mountDelete(deleteState("archived", {
      deletedThreads: 3,
      keptLiveThreads: 0,
      keptArchivedThreads: 0,
    }));
    expect(view.text()).toContain(
      i18n.t("layout:workspaceDialogs.deleteShelvedOnlyDescription", { deleted: 3 }),
    );
    view.unmount();
  });

  it("falls back to the plain sentence when a shelf delete removes nothing", () => {
    // No counts at all: there is no number to promise, and the general sentence
    // is the honest one.
    const view = mountDelete(deleteState("archived", {
      deletedThreads: 0,
      keptLiveThreads: 0,
      keptArchivedThreads: 0,
    }));
    expect(view.text()).toContain(i18n.t("layout:workspaceDialogs.deleteActiveOnlyDescription"));
    view.unmount();
  });

  it("names the shelved conversations kept by a workspace-list delete", () => {
    const view = mountDelete(deleteState("active", {
      deletedThreads: 0,
      keptLiveThreads: 0,
      keptArchivedThreads: 2,
    }));
    expect(view.text()).toContain(
      i18n.t("layout:workspaceDialogs.deleteKeptDescription", { kept: 2 }),
    );
    view.unmount();
  });
});
