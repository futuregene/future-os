// @vitest-environment jsdom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { Composer } from "./Composer";

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({ onDragDropEvent: async () => () => {} }),
}));
vi.mock("../../integrations/tauri/invoke", () => ({
  invokeCommand: vi.fn(async (command: string) => command === "list_agent_providers" ? { builtin: [], custom: [] } : []),
}));
(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

function deferred() {
  let resolve!: () => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<void>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

it("holds submission while the send path prepares, keeping the typed draft", async () => {
  // The new-conversation screen is not ready to build a request until the model
  // catalogue arrives. Blocking it must not lock the editor: a locked box
  // silently drops what the reader types, which is how a first message used to
  // disappear right after a workspace was created — no thread, no draft, no word
  // about why.
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const onSend = vi.fn(async () => {});
  try {
    await act(async () => root.render(<Composer onSend={onSend} modelOptions={[]} preparing />));
    const editor = host.querySelector<HTMLElement>("[role=textbox]")!;
    expect(editor.getAttribute("contenteditable")).not.toBe("false");
    expect(host.querySelector("[role=status]")?.textContent).toBe("Loading models…");
    expect(host.querySelector<HTMLButtonElement>("button[type=submit]")!.title).toBe("Loading models…");
    act(() => {
      editor.textContent = "draft before the catalog loads";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(host.querySelector<HTMLButtonElement>("button[type=submit]")!.disabled).toBe(true);
    await act(async () => {
      host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      editor.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    });
    expect(onSend).not.toHaveBeenCalled();
    expect(editor.textContent).toBe("draft before the catalog loads");
    // The catalogue arrives: the same draft is still there and now goes out.
    await act(async () => root.render(<Composer onSend={onSend} modelOptions={[]} preparing={false} />));
    expect(host.querySelector("[role=status]")).toBeNull();
    expect(host.querySelector<HTMLButtonElement>("button[type=submit]")!.disabled).toBe(false);
    await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(onSend).toHaveBeenCalledTimes(1);
    expect(onSend).toHaveBeenCalledWith({ attachments: [], content: "draft before the catalog loads" });
  }
  finally {
    act(() => root.unmount());
    host.remove();
  }
});

it("asks for a model instead of sending when there is none, keeping the draft", async () => {
  // The state that used to be permanent on a fresh install: no account and no
  // provider, so the catalogue is empty for good. A disabled button with
  // "Loading models…" beside it told the reader to wait for something that was
  // never coming; the click now hands over to the caller, and the sentence that
  // was already typed stays exactly where it is.
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const onSend = vi.fn(async () => {});
  const onSendBlocked = vi.fn();
  try {
    await act(async () => root.render(
      <Composer onSend={onSend} onSendBlocked={onSendBlocked} modelOptions={[]} sendBlocked />,
    ));
    const editor = host.querySelector<HTMLElement>("[role=textbox]")!;
    expect(host.querySelector("[role=status]")?.textContent).toBe("Sign in or configure a model");
    const submit = host.querySelector<HTMLButtonElement>("button[type=submit]")!;
    expect(submit.title).toBe("No model yet: sign in to FutureOS, or configure your own");

    act(() => {
      editor.textContent = "my first message";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    // Live on purpose: a click is the one way to reach the way out.
    expect(submit.disabled).toBe(false);
    await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));

    expect(onSendBlocked).toHaveBeenCalledTimes(1);
    expect(onSend).not.toHaveBeenCalled();
    expect(editor.textContent).toBe("my first message");
  }
  finally {
    act(() => root.unmount());
    host.remove();
  }
});

it.each(["accepted", "rejected", "edited"] as const)("handles %s delivery without losing a draft", async (outcome) => {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const delivery = deferred();
  const onSend = vi.fn(() => delivery.promise);
  try {
    await act(async () => root.render(<Composer onSend={onSend} modelOptions={[]} />));
    const editor = host.querySelector<HTMLElement>("[role=textbox]")!;
    act(() => {
      editor.textContent = "submitted prompt";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(onSend).toHaveBeenCalledTimes(1);
    // The box empties on submit, not on delivery: the conversation shows the
    // message optimistically, so a pending delivery must not leave a second
    // copy of it in the composer.
    expect(editor.textContent).toBe("");
    if (outcome === "edited") {
      act(() => {
        editor.textContent = "my next draft";
        editor.dispatchEvent(new Event("input", { bubbles: true }));
      });
    }
    await act(async () => {
      if (outcome === "rejected")
        delivery.reject(new Error("delivery failed"));
      else
        delivery.resolve();
      await delivery.promise.catch(() => {});
    });
    expect(editor.textContent).toBe(outcome === "accepted" ? "" : outcome === "edited" ? "my next draft" : "submitted prompt");
  }
  finally {
    act(() => root.unmount());
    host.remove();
  }
});

it("empties the box before delivery settles, so the message never shows twice", async () => {
  // regression: the thread's optimistic bubble appears as soon as the send
  // pipeline starts, while clearing used to wait for the agent's acceptance
  // handshake — leaving the same message in the thread and in the composer for
  // as long as that handshake took.
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const delivery = deferred();
  const onSend = vi.fn(() => delivery.promise);
  try {
    await act(async () => root.render(<Composer onSend={onSend} modelOptions={[]} />));
    const editor = host.querySelector<HTMLElement>("[role=textbox]")!;
    act(() => {
      editor.textContent = "hello there";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    // Same tick as the submit — the delivery promise is still pending here.
    expect(onSend).toHaveBeenCalledWith({ attachments: [], content: "hello there" });
    expect(editor.textContent).toBe("");
    await act(async () => {
      delivery.resolve();
      await delivery.promise;
    });
    expect(editor.textContent).toBe("");
  }
  finally {
    act(() => root.unmount());
    host.remove();
  }
});

it("restores the submitted draft, and its stored copy, when delivery is refused", async () => {
  // error-path: the hand-over is optimistic, so a rejection has to undo it —
  // the message must be editable again, and a reload of this conversation must
  // find it.
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<Composer draftKey="T1" onSend={() => Promise.reject(new Error("already running"))} modelOptions={[]} />));
    const editor = host.querySelector<HTMLElement>("[role=textbox]")!;
    act(() => {
      editor.textContent = "keep me";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    expect(editor.textContent).toBe("keep me");
    expect(sessionStorage.getItem("composer-draft:T1")).toContain("keep me");
  }
  finally {
    act(() => root.unmount());
    host.remove();
    sessionStorage.clear();
  }
});

it("keeps a draft typed after the send instead of restoring the refused message", async () => {
  // concurrency: the user started the next message while the delivery was in
  // flight, so their draft wins — the refused text stays readable in the thread.
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const delivery = deferred();
  try {
    await act(async () => root.render(<Composer onSend={() => delivery.promise} modelOptions={[]} />));
    const editor = host.querySelector<HTMLElement>("[role=textbox]")!;
    act(() => {
      editor.textContent = "first message";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    act(() => {
      editor.textContent = "my new draft";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => {
      delivery.reject(new Error("delivery failed"));
      await delivery.promise.catch(() => {});
    });
    expect(editor.textContent).toBe("my new draft");
  }
  finally {
    act(() => root.unmount());
    host.remove();
  }
});

it("does not restore a refused message into the conversation the user switched to", async () => {
  // concurrency: the send belonged to T1 while the composer now holds T2, so
  // T1's refusal must not paste its message into T2.
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const delivery = deferred();
  try {
    await act(async () => root.render(<Composer draftKey="T1" onSend={() => delivery.promise} modelOptions={[]} />));
    const editor = host.querySelector<HTMLElement>("[role=textbox]")!;
    act(() => {
      editor.textContent = "T1 message";
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    await act(async () => root.render(<Composer draftKey="T2" onSend={() => delivery.promise} modelOptions={[]} />));
    await act(async () => {
      delivery.reject(new Error("delivery failed"));
      await delivery.promise.catch(() => {});
    });
    expect(editor.textContent).toBe("");
    expect(sessionStorage.getItem("composer-draft:T2")).toBeNull();
  }
  finally {
    act(() => root.unmount());
    host.remove();
    sessionStorage.clear();
  }
});
