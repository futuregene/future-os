import { createElement, useState, type ComponentProps } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { ComposerDock } from "../components/ComposerDock";
import { useCompactContext } from "../useCompactContext";
import { useSendMessage } from "../useSendMessage";
import { emptyTimeline } from "@future-os/remote-client/timeline";
import type { CompactionOutcome } from "../../../remote/types";
import { SkillPicker } from "../components/SkillPicker";
import { SessionPicker } from "../components/SessionPicker";
import { SkillSuggestionCard } from "../components/SkillSuggestionCard";
import { SkillDetailsDialog } from "../components/SkillDetailsDialog";
import { SendChoiceSheet } from "../components/SendChoiceSheet";
import { ChoiceSheet } from "../components/ChoiceSheet";
import { choiceAnswerFromCard, pickChoiceOption } from "../choiceAnswer";
import { SendQueuePanel, sendQueueListHeight } from "../components/SendQueuePanel";
import { PendingApprovalCard } from "../messages/PendingApprovalCard";
import { deleteTemporaryAttachment } from "../../../remote/files";
import { resources } from "../../../i18n/locales";
import { CircleAlert } from "lucide-react-native";
import { StyleSheet, Text, TextInput, View } from "react-native";

let mockDimensions = { width: 390, height: 844, scale: 1, fontScale: 1 };
jest.mock("react-native", () => {
  const actual = jest.requireActual("react-native");
  return new Proxy(actual, {
    get: (target, key) => key === "useWindowDimensions" ? () => mockDimensions : Reflect.get(target, key),
  });
});

jest.mock("lucide-react-native", () => Object.fromEntries(["ArchiveRestore", "ArrowDown", "Check", "ChevronDown", "ChevronUp", "CircleAlert", "FileText", "Image", "Info", "Lightbulb", "ListPlus", "MessageCircle", "Paperclip", "Pencil", "Play", "Plus", "RotateCcw", "Send", "Slash", "Square", "Trash2", "X", "Zap"].map(name => [name, () => null])));
// The composer takes `t` as a prop, but the details dialog and the surfaces
// below it call `useTranslation` themselves. Standing up the real i18n module
// would drag expo-localization into a component test; the translations are
// covered by src/i18n/__tests__, so here they only need to not throw.
jest.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
// The details dialog renders a full-screen surface, which reads the safe-area
// insets. Outside a provider that hook throws, so use the package's own mock.
jest.mock("react-native-safe-area-context", () =>
  jest.requireActual("react-native-safe-area-context/jest/mock").default);
jest.mock("../messages/PendingApprovalCard", () => ({ PendingApprovalCard: jest.fn(() => null) }));
const mockRemoteControls = {
  capabilities: new Set<string>(), desktopReadable: false, desktopSettingsRevision: 0,
  getFusionSettings: jest.fn(),
};
jest.mock("../../../remote/RemoteContext", () => ({
  useRemote: jest.fn(), useRemoteControls: () => mockRemoteControls,
}));
jest.mock("../../../remote/files", () => ({ deleteTemporaryAttachment: jest.fn() }));
// The picker itself is replaced, but its sizing helpers are the real ones: the
// composer's height budget is what's under test here.
jest.mock("../components/SkillPicker", () => ({
  ...jest.requireActual("../components/SkillPicker"),
  SkillPicker: jest.fn(() => null),
}));
test("streaming allows drafting while one stop press sends a request and exposes its outcome", async () => {
  let resolve!: () => void;
  const abort = jest.fn(() => new Promise<void>(done => { resolve = done; }));
  const info = jest.spyOn(console, "info").mockImplementation(() => {});
  const props = {
    message: "", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote: { draft: false, selectedSessionId: "s1", desktopOnline: true, connectionPresentation: { level: "connected" }, models: [], modelId: "model", streaming: true, abort },
    openAttachmentMenu: jest.fn(), send: jest.fn(), atLatest: true, scrollToLatest: jest.fn(),
    pendingApprovals: [], approvalSubmitting: null, approvalError: null,
    decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(),
  } as unknown as ComponentProps<typeof ComposerDock>;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(ComposerDock, props)); });
  const button = (label: string) => tree.root.findAll(node => node.props.accessibilityLabel === label && typeof node.props.onPress === "function")[0]!;
  try {
    const statusLines = () => tree.root.findByProps({ testID: "composer-execution-status" })
      .findAllByType(Text).map(node => node.props.children);
    expect(statusLines()).toEqual(["chat.executionPreview"]);
    expect(tree.root.findByType(TextInput).props.editable).toBe(true);
    expect(button("chat.stop").props.disabled).toBe(false);
    act(() => button("chat.stop").props.onPress());
    expect(statusLines()).toEqual(["chat.stopping"]);
    expect(abort).toHaveBeenCalledTimes(1);
    expect(button("chat.stopping").props.disabled).toBe(true);
    expect(button("chat.stopping").props.accessibilityState.busy).toBe(true);
    for (let i = 0; i < 100; i++) {
      act(() => tree.update(createElement(ComposerDock, { ...props, pendingApprovals: [] })));
    }
    expect(abort).toHaveBeenCalledTimes(1);
    await act(async () => resolve());
    expect(button("chat.stop").props.disabled).toBe(false);
    expect(statusLines()).toEqual(["chat.executionStopping"]);
    abort.mockRejectedValueOnce(new Error("not_connected"));
    await act(async () => button("chat.stop").props.onPress());
    expect(statusLines()).toEqual(["chat.executionStopFailed"]);
    expect(button("chat.stop").props.disabled).toBe(false);
    act(() => tree.update(createElement(ComposerDock, { ...props, remote: { ...props.remote, streaming: false } })));
    expect(tree.root.findAllByType(Text).some(node => node.props.children === "chat.executionStopFailed")).toBe(false);
  } finally {
    act(() => tree.unmount());
    info.mockRestore();
  }
});

test("the recommendation wait locks the input and spins the send button", () => {
  const send = jest.fn(async () => {});
  const props = {
    message: "查一下这个基因在人群中的频率", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote: { draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, busy: false, abort: jest.fn() },
    openAttachmentMenu: jest.fn(), send, atLatest: true, scrollToLatest: jest.fn(),
    pendingApprovals: [], approvalSubmitting: null, approvalError: null,
    decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(),
  } as unknown as ComponentProps<typeof ComposerDock>;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(ComposerDock, { ...props, skillEvaluating: true })); });
  const input = () => tree.root.findByType(TextInput);
  const button = (label: string) => tree.root.findAll(node => node.props.accessibilityLabel === label && node.props.onPress)[0];
  try {
    // The message that goes out must be the one being evaluated, so drafting is
    // closed too — and the send button says why instead of looking dead.
    expect(input().props.editable).toBe(false);
    expect(button("chat.send")).toBeUndefined();
    const evaluating = button("chat.findingSkill")!;
    expect(evaluating.props.disabled).toBe(true);
    expect(evaluating.props.accessibilityState.busy).toBe(true);
    act(() => evaluating.props.onPress());
    act(() => input().props.onSubmitEditing());
    expect(send).not.toHaveBeenCalled();

    act(() => tree.update(createElement(ComposerDock, { ...props, skillEvaluating: false })));
    expect(input().props.editable).toBe(true);
    expect(button("chat.send")!.props.disabled).toBe(false);
    act(() => button("chat.send")!.props.onPress());
    expect(send).toHaveBeenCalledTimes(1);
  } finally {
    act(() => tree.unmount());
  }
});

test("an archived conversation locks the composer and says where to undo it", () => {
  const send = jest.fn(async () => {});
  const props = {
    message: "one more question", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote: { draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, busy: false, abort: jest.fn() },
    openAttachmentMenu: jest.fn(), send, atLatest: true, scrollToLatest: jest.fn(),
    pendingApprovals: [], approvalSubmitting: null, approvalError: null,
    decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(),
  } as unknown as ComponentProps<typeof ComposerDock>;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(ComposerDock, { ...props, archived: true })); });
  const input = () => tree.root.findByType(TextInput);
  const button = (label: string) => tree.root.findAll(node => node.props.accessibilityLabel === label && node.props.onPress)[0];
  try {
    // The desktop refuses a prompt into an archived session, so the phone does
    // not offer one: no editing, no send, and a line saying where to undo it.
    expect(input().props.editable).toBe(false);
    expect(button("chat.send")!.props.disabled).toBe(true);
    act(() => button("chat.send")!.props.onPress());
    act(() => input().props.onSubmitEditing());
    expect(send).not.toHaveBeenCalled();
    expect(tree.root.findAll(node => node.props.testID === "composer-archived-banner")
      .length).toBeGreaterThan(0);

    act(() => tree.update(createElement(ComposerDock, { ...props, archived: false })));
    expect(input().props.editable).toBe(true);
    act(() => button("chat.send")!.props.onPress());
    expect(send).toHaveBeenCalledTimes(1);
    expect(tree.root.findAll(node => node.props.testID === "composer-archived-banner")
      .length).toBe(0);
  } finally {
    act(() => tree.unmount());
  }
});

test("a shelved conversation offers its restore where it is read", () => {
  const onRestore = jest.fn();
  const props = {
    message: "", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote: { draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, busy: false, abort: jest.fn() },
    openAttachmentMenu: jest.fn(), send: jest.fn(async () => {}), atLatest: true,
    scrollToLatest: jest.fn(), pendingApprovals: [], approvalSubmitting: null,
    approvalError: null, decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(),
  } as unknown as ComponentProps<typeof ComposerDock>;
  let tree!: ReactTestRenderer;
  const restore = () => tree.root.findAll(node =>
    node.props.accessibilityLabel === "sessions.restore" && node.props.onPress)[0];
  try {
    // A machine that answered `archive_v1`: the phone undoes the shelf itself,
    // so the banner is a statement plus the control that changes it — not an
    // instruction to go and find a desktop.
    act(() => {
      tree = create(createElement(ComposerDock, { ...props, archived: true, onRestore }));
    });
    expect(restore()).toBeDefined();
    expect(tree.root.findAll(node =>
      typeof node.props.children === "string" && node.props.children === "chat.archivedRestoreHint")
      .length).toBeGreaterThan(0);
    act(() => restore()!.props.onPress());
    expect(onRestore).toHaveBeenCalledTimes(1);

    // The restore is in flight: the control says so and takes no second tap.
    act(() => {
      tree.update(createElement(ComposerDock, {
        ...props, archived: true, onRestore, restoringArchived: true,
      }));
    });
    expect(restore()!.props.disabled).toBe(true);

    // A machine too old for the command keeps the old sentence and offers
    // nothing it would refuse.
    act(() => tree.update(createElement(ComposerDock, { ...props, archived: true })));
    expect(restore()).toBeUndefined();
    expect(tree.root.findAll(node =>
      typeof node.props.children === "string" && node.props.children === "chat.archivedReadOnly")
      .length).toBeGreaterThan(0);
  } finally {
    act(() => tree.unmount());
  }
});

test("streaming keeps the next draft through updates and completion without submitting it", () => {
  const send = jest.fn(async () => {});
  const props = {
    attachments: [], setAttachments: jest.fn(), supportsImages: true,
    activeModelLabel: "model", t: (key: string) => key,
    remote: { draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: true, busy: false, abort: jest.fn() },
    openAttachmentMenu: jest.fn(), send, atLatest: true, scrollToLatest: jest.fn(),
    pendingApprovals: [], approvalSubmitting: null, approvalError: null,
    decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(),
  } as unknown as ComponentProps<typeof ComposerDock>;
  function Harness({ streaming, busy = false, desktopOnline = true }: { streaming: boolean; busy?: boolean; desktopOnline?: boolean }) {
    const [message, setMessage] = useState("");
    return createElement(ComposerDock, {
      ...props, message, setMessage,
      remote: { ...props.remote, streaming, busy, desktopOnline },
    });
  }
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(Harness, { streaming: true })); });
  const input = () => tree.root.findByType(TextInput);
  const button = (label: string) => tree.root.findAll(node => node.props.accessibilityLabel === label && node.props.onPress)[0];
  try {
    const originalInput = input();
    expect(input().props.editable).toBe(true);
    act(() => input().props.onChangeText("下一条消息\n  保留空格 "));
    // The keyboard's submit is the send key, and a send while the reply streams
    // is no longer refused here: it is the same decision the send slot offers.
    act(() => tree.update(createElement(Harness, { streaming: true })));
    act(() => input().props.onSubmitEditing());
    expect(send).toHaveBeenCalledTimes(1);
    expect(button("chat.send")).toBeUndefined();
    // A draft while the run streams turns the send slot into a question — hand
    // it to the session, or interrupt and send — so Stop is not the only control.
    expect(button("chat.stop")).toBeUndefined();
    expect(button("chat.chooseSend")).toBeDefined();
    for (let i = 0; i < 20; i++) {
      act(() => tree.update(createElement(Harness, { streaming: true })));
    }
    act(() => tree.update(createElement(Harness, { streaming: false })));
    expect(input()).toBe(originalInput);
    expect(input().props.value).toBe("下一条消息\n  保留空格 ");
    expect(send).toHaveBeenCalledTimes(1);
    expect(button("chat.send")!.props.disabled).toBe(false);
    act(() => button("chat.send")!.props.onPress());
    expect(send).toHaveBeenCalledTimes(2);
    act(() => input().props.onSubmitEditing());
    expect(send).toHaveBeenCalledTimes(3);
    for (const state of [{ busy: true }, { desktopOnline: false }]) {
      act(() => tree.update(createElement(Harness, { streaming: false, ...state })));
      expect(button("chat.send")!.props.disabled).toBe(true);
      act(() => input().props.onSubmitEditing());
      expect(send).toHaveBeenCalledTimes(3);
      expect(input().props.value).toBe("下一条消息\n  保留空格 ");
    }
  } finally { act(() => tree.unmount()); }
});

test("compaction leaves the send button live and the draft leaves with the tap", () => {
  const send = jest.fn(async () => {});
  const props = {
    message: "next message", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote: { draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, compacting: true, busy: false, abort: jest.fn() },
    openAttachmentMenu: jest.fn(), send, atLatest: true, scrollToLatest: jest.fn(),
    pendingApprovals: [], approvalSubmitting: null, approvalError: null,
    decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(),
  } as unknown as ComponentProps<typeof ComposerDock>;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(ComposerDock, props)); });
  const button = (label: string) => tree.root.findAll(node => node.props.accessibilityLabel === label && node.props.onPress)[0]!;
  try {
    expect(tree.root.findByType(TextInput).props.editable).toBe(true);
    // The Agent accepts a prompt while it compacts and holds it in the session's
    // queue, so the composer must not be dead for the whole summary — minutes on
    // a long conversation.
    expect(button("chat.send").props.disabled).toBe(false);
    act(() => button("chat.send").props.onPress());
    expect(send).toHaveBeenCalledTimes(1);
    expect(props.setMessage).not.toHaveBeenCalled();
    expect(tree.root.findByType(TextInput).props.value).toBe("next message");
  } finally { act(() => tree.unmount()); }
});

test("manual compaction is a slash action, gated by the Desktop and never a toolbar button", () => {
  const onCompactContext = jest.fn();
  const props = {
    message: "/", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote: { draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, compacting: false, busy: false, abort: jest.fn(),
      capabilities: new Set(["skills_v1", "compaction_v1"]), listSkills: jest.fn(async () => []) },
    openAttachmentMenu: jest.fn(), send: jest.fn(), atLatest: true, scrollToLatest: jest.fn(),
    pendingApprovals: [], approvalSubmitting: null, approvalError: null,
    decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(),
    onCompactContext,
  } as unknown as ComponentProps<typeof ComposerDock>;
  const picker = jest.requireMock("../components/SkillPicker").SkillPicker as jest.Mock;
  let tree!: ReactTestRenderer;
  const openMenu = () => {
    act(() => tree.root.findByType(TextInput).props.onFocus());
    // A real caret sits after the typed token; running an action clears the
    // draft, so the caret must be put back for the menu to reopen.
    act(() => tree.root.findByType(TextInput).props.onSelectionChange({ nativeEvent: { selection: { start: 1, end: 1 } } }));
    act(() => tree.root.findByType(TextInput).props.onChangeText("/"));
  };
  const actions = () => picker.mock.calls.at(-1)?.[0].actions ?? [];
  const runAction = () => picker.mock.calls.at(-1)?.[0].onActionSelect;
  try {
    act(() => { tree = create(createElement(ComposerDock, props)); });
    openMenu();
    expect(actions()).toHaveLength(1);
    expect(actions()[0]).toMatchObject({ id: "compact", label: "chat.compactContext" });
    act(() => runAction()(actions()[0]));
    expect(onCompactContext).toHaveBeenCalledTimes(1);
    // The typed command is a control, not draft text: running the action must
    // remove it, or the next send would post "/压缩" as a message.
    expect(props.setMessage).toHaveBeenLastCalledWith("");

    // Each gate is checked on a freshly opened menu: running the action closed
    // it (and cleared the draft), so the picker's last props are stale.
    for (const remote of [
      { capabilities: new Set(["skills_v1"]) },
      { compacting: true },
      { streaming: true },
    ]) {
      act(() => tree.update(createElement(ComposerDock, {
        ...props,
        remote: { ...props.remote, ...remote },
      })));
      openMenu();
      expect(actions()).toHaveLength(0);
    }
  } finally { act(() => tree.unmount()); }
});

test.each(["committed", "failed", "unchanged", "timeout", "unobserved"] as const)("real slash action keeps sending available during compaction, preserves the draft and releases on %s", async status => {
  let acknowledge!: (value: { sessionId: string; operationId: string }) => void;
  let finish!: (outcome: CompactionOutcome) => void;
  const ack = new Promise<{ sessionId: string; operationId: string }>(done => { acknowledge = done; });
  const terminal = new Promise<CompactionOutcome>(done => { finish = done; });
  const compact = jest.fn(() => ack);
  const send = jest.fn(async () => {});
  const remote = {
    selectedSessionId: "s1", draft: false, streaming: false, compacting: false, busy: false, desktopOnline: true,
    connectionPresentation: { level: "connected" }, models: [], modelId: "model", timeline: emptyTimeline(),
    credentials: { pairId: "pair" }, presence: { bridgeInstanceId: "bridge" },
    capabilities: new Set(["skills_v1", "compaction_v1"]), listSkills: jest.fn(async () => []),
    compactContext: compact, awaitCompactionOutcome: jest.fn(() => terminal), abort: jest.fn(),
  } as unknown as Parameters<typeof useCompactContext>[0];
  const props = {
    attachments: [], setAttachments: jest.fn(), supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote, openAttachmentMenu: jest.fn(), send, atLatest: true, scrollToLatest: jest.fn(),
    pendingApprovals: [], approvalSubmitting: null, approvalError: null, decideApproval: jest.fn(),
    selectorOpen: false, setSelectorOpen: jest.fn(),
  } as unknown as ComponentProps<typeof ComposerDock>;
  function Harness() {
    const [message, setMessage] = useState("keep /压缩 next");
    const operation = useCompactContext(remote, props.t);
    return createElement(ComposerDock, { ...props, message, setMessage, onCompactContext: operation.compact, compactionPending: operation.pending });
  }
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(Harness)); });
  const input = () => tree.root.findByType(TextInput);
  const button = (label: string) => tree.root.findAll(node => node.props.accessibilityLabel === label && node.props.onPress)[0]!;
  try {
    act(() => input().props.onFocus());
    act(() => input().props.onSelectionChange({ nativeEvent: { selection: { start: 8, end: 8 } } }));
    const picker = tree.root.findByType(SkillPicker);
    act(() => picker.props.onActionSelect(picker.props.actions[0]));
    expect(compact).toHaveBeenCalledTimes(1);
    expect(input().props.value).toBe("keep next");
    expect(input().props.editable).toBe(true);
    // Compaction no longer locks the send: a tap is held until it settles.
    expect(button("chat.send").props.disabled).toBe(false);
    act(() => { button("chat.send").props.onPress(); input().props.onSubmitEditing(); });
    expect(send).toHaveBeenCalledTimes(2);
    await act(async () => acknowledge({ sessionId: "s1", operationId: "cmp" }));
    expect(button("chat.send").props.disabled).toBe(false);
    const outcome: CompactionOutcome = status === "unchanged" ? { status, alreadyCompacted: true, reused: true } : { status };
    await act(async () => finish(outcome));
    expect(button("chat.send").props.disabled).toBe(false);
    expect(input().props.value).toBe("keep next");
    act(() => button("chat.send").props.onPress());
    expect(send).toHaveBeenCalledTimes(3);
  } finally { act(() => tree.unmount()); }
});

test("only the approval which failed receives the error", () => {
  type Props = ComponentProps<typeof ComposerDock>;
  const props = {
    message: "", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote: { draft: false, desktopOnline: true, connectionPresentation: { customerState: "connected" }, models: [], modelId: "model", streaming: false },
    openAttachmentMenu: jest.fn(), send: jest.fn(), atLatest: true, scrollToLatest: jest.fn(),
    showOffline: false, pendingApprovals: ["a", "b"].map(id => ({
      id, kind: "approval", payload: { approval_request_id: id },
    })), approvalSubmitting: null, approvalError: { id: "a", message: "failed" },
    decideApproval: jest.fn(), setComposerHeight: jest.fn(), keyboardLift: 0,
    selectorOpen: false, setSelectorOpen: jest.fn(),
  } as unknown as Props;
  let renderer: ReactTestRenderer;
  act(() => { renderer = create(createElement(ComposerDock, props)); });
  try {
    const cards = renderer!.root.findAllByType(PendingApprovalCard);
    expect(cards).toHaveLength(2);
    expect(cards[0]!.props.error).toBe("failed");
    expect(cards[1]!.props.error).toBeNull();

    // Transcript text updates recreate the filtered array, not the approval
    // objects. They must not re-render the input/docked cards 100 times.
    const card = PendingApprovalCard as jest.Mock;
    const initialCalls = card.mock.calls.length;
    for (let i = 0; i < 100; i++) {
      act(() => renderer!.update(createElement(ComposerDock, {
        ...props, pendingApprovals: [...props.pendingApprovals],
      })));
    }
    expect(card).toHaveBeenCalledTimes(initialCalls);

    const decide = jest.fn(async () => {});
    act(() => renderer!.update(createElement(ComposerDock, {
      ...props, decideApproval: decide, remote: { ...props.remote, streaming: true },
    })));
    expect(card).toHaveBeenCalledTimes(initialCalls + 2);
    act(() => renderer!.root.findAllByType(PendingApprovalCard)[0]!.props.onDecision("approved"));
    expect(decide).toHaveBeenCalledWith("a", "approved");
  } finally {
    act(() => renderer!.unmount());
  }
});

test.each([
  [320, 1], [375, 1], [390, 1], [430, 1], [820, 1], [320, 1.6], [430, 1.6],
])("composer keeps all controls on one toolbar at width %i / font scale %f", (width, fontScale) => {
  mockDimensions = { width, fontScale, height: 844, scale: 1 };
  const send = jest.fn(async () => {});
  const setSelectorOpen = jest.fn();
  const props = {
    message: "Hello", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    supportsImages: true, activeModelLabel: "A very long model label", t: (key: string) => key,
    remote: { draft: true, desktopOnline: true, connectionPresentation: { customerState: "connected" }, models: [], modelId: "model", thinkingLevel: "high", streaming: false, fileTransferSupported: true },
    openAttachmentMenu: jest.fn(), send, atLatest: true, scrollToLatest: jest.fn(),
    showOffline: false, pendingApprovals: [], approvalSubmitting: null, approvalError: null,
    decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen,
  } as unknown as ComponentProps<typeof ComposerDock>;
  let tree: ReactTestRenderer;
  act(() => { tree = create(createElement(ComposerDock, props)); });
  try {
    const button = (label: string) => tree!.root.findAll(node => node.props.accessibilityLabel === label && typeof node.props.onPress === "function")[0]!;
    for (const label of ["chat.send", "attachment.add"]) {
      const control = button(label);
      expect(StyleSheet.flatten(control.props.style({ pressed: false }))).toMatchObject({ width: 44, height: 44 });
    }
    const selectors = tree!.root.findAllByType(View).find(node =>
      StyleSheet.flatten(node.props.style)?.flexBasis === "100%",
    );
    expect(selectors).toBeUndefined();
    expect(tree!.root.findAllByType(View).some(node => StyleSheet.flatten(node.props.style)?.flexWrap === "wrap")).toBe(false);
    const slash = button("skills.choose");
    expect(StyleSheet.flatten(slash.props.style({ pressed: false }))).toMatchObject({ width: 32, height: 44 });
    expect(slash.props.hitSlop).toEqual({ left: 6, right: 6 });
    const model = button("chat.model: A very long model label, chat.thinkingLevel: high");
    expect(StyleSheet.flatten(model.props.style({ pressed: false })).paddingHorizontal).toBe(8);
    expect(StyleSheet.flatten(tree!.root.findByType(TextInput).props.style).paddingHorizontal).toBe(16);
    expect(model.findAllByType(Text).map(node => node.props.children)).toContain("A very long model label");
    // No catalogue model matches `model`, so the stored level is shown as-is;
    // this test's `t` returns the key, so an untranslated level falls back to
    // the raw wire value instead of leaking "thinking.high".
    expect(model.findAllByType(Text).map(node => node.props.children)).toContain("high");
    act(() => model.props.onPress());
    expect(setSelectorOpen).toHaveBeenCalledWith(true);
    act(() => button("chat.send").props.onPress());
    expect(send).toHaveBeenCalledTimes(1);
  } finally {
    act(() => tree!.unmount());
    mockDimensions = { width: 390, height: 844, scale: 1, fontScale: 1 };
  }
});

test("composer grows with measured text, scrolls at its cap and shrinks when cleared", () => {
  const props = {
    message: "A restored or pasted multiline draft\n", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote: { draft: true, desktopOnline: true, connectionPresentation: { customerState: "connected" }, models: [], modelId: "model", streaming: false },
    openAttachmentMenu: jest.fn(), send: jest.fn(), atLatest: true, scrollToLatest: jest.fn(),
    showOffline: false, pendingApprovals: [], approvalSubmitting: null, approvalError: null,
    decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(),
  } as unknown as ComponentProps<typeof ComposerDock>;
  let tree: ReactTestRenderer;
  act(() => { tree = create(createElement(ComposerDock, props)); });
  try {
    const input = () => tree!.root.findByType(TextInput);
    const height = () => StyleSheet.flatten(input().props.style).height;
    const measure = () => tree!.root.findAllByType(Text).find(node => node.props.onLayout)!;
    const layoutText = (height: number) => act(() => measure().props.onLayout({ nativeEvent: { layout: { height } } }));
    expect(height()).toBe(46);
    // Extra top clearance must also be included in multiline measurement.
    const textInsets = { paddingTop: 12, paddingBottom: 8, paddingHorizontal: 16 };
    expect(StyleSheet.flatten(input().props.style)).toMatchObject(textInsets);
    expect(StyleSheet.flatten(measure().props.style)).toMatchObject(textInsets);
    // A sentinel makes the trailing empty line measurable; it never enters the input value.
    expect(measure().props.children).toBe(`${props.message}\u200b`);
    expect(input().props.value).toBe(props.message);
    expect(measure().parent!.props.importantForAccessibility).toBe("no-hide-descendants");
    for (const size of [82, 150, 210]) {
      layoutText(size);
      expect(height()).toBe(size);
      expect(input().props.scrollEnabled).toBe(false);
    }
    layoutText(500);
    expect(height()).toBe(240);
    expect(input().props.scrollEnabled).toBe(true);

    // Rotation / narrower wrapping updates the same input rather than losing focus.
    const originalInput = input();
    mockDimensions = { ...mockDimensions, width: 320, height: 500, fontScale: 1.6 };
    act(() => tree!.update(createElement(ComposerDock, { ...props, message: "Shorter text" })));
    expect(height()).toBe(150);
    expect(input()).toBe(originalInput);
    layoutText(90);
    expect(height()).toBe(90);
    expect(input().props.scrollEnabled).toBe(false);
    act(() => tree!.update(createElement(ComposerDock, { ...props, message: "" })));
    expect(height()).toBe(46);
    expect(input().props.scrollEnabled).toBe(false);
    layoutText(20);
    expect(height()).toBe(46);
  } finally {
    act(() => tree!.unmount());
    mockDimensions = { width: 390, height: 844, scale: 1, fontScale: 1 };
  }
});

test("slash button opens above the composer and skill selection edits without sending", () => {
  const send = jest.fn();
  const listSkills = jest.fn(async () => []);
  const props = {
    attachments: [], setAttachments: jest.fn(), supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote: { draft: true, desktopOnline: true, connectionPresentation: { customerState: "connected" }, models: [], modelId: "model", streaming: false, capabilities: new Set(["skills_v1"]), listSkills },
    openAttachmentMenu: jest.fn(), send, atLatest: true, scrollToLatest: jest.fn(),
    showOffline: false, pendingApprovals: [], approvalSubmitting: null, approvalError: null,
    decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(), keyboardHeight: 300,
  } as unknown as ComponentProps<typeof ComposerDock>;
  function Harness() {
    const [message, setMessage] = useState("Hello");
    return createElement(ComposerDock, { ...props, message, setMessage });
  }
  let tree: ReactTestRenderer;
  act(() => { tree = create(createElement(Harness)); });
  try {
    const button = () => tree!.root.findAll(node => node.props.accessibilityLabel === "skills.choose" && node.props.onPress)[0]!;
    act(() => button().props.onPress());
    const picker = tree!.root.findByType(SkillPicker);
    expect(picker.props.supported).toBe(true);
    expect(picker.props.load).toBe(listSkills);
    expect(picker.props.query).toBe("");
    expect(tree!.root.findByType(TextInput).props.value).toBe("Hello /");
    // Text updates must filter immediately, even before native selection events.
    act(() => tree!.root.findByType(TextInput).props.onChangeText("Hello /web"));
    expect(tree!.root.findByType(SkillPicker).props.query).toBe("web");
    act(() => picker.props.onSelect("future-web"));
    expect(tree!.root.findByType(TextInput).props.value).toBe("Hello /future-web ");
    expect(tree!.root.findAllByType(SkillPicker)).toHaveLength(0);
    expect(send).not.toHaveBeenCalled();
    act(() => tree!.update(createElement(ComposerDock, { ...props, message: "draft", setMessage: jest.fn(), remote: { ...props.remote, busy: true } })));
    expect(button().props.disabled).toBe(true);
    expect(tree!.root.findByType(TextInput).props.editable).toBe(false);
  } finally { act(() => tree!.unmount()); }
});

test("typing # opens the conversation picker and picking one writes the reference", () => {
  // The `/` path has its own case above; this is the `#` one, through the same
  // dock. It is the only coverage that proves the sessions catalogue the screen
  // hands down actually reaches the menu on this platform.
  const sessions = [
    { sessionId: "s2", threadId: "t2", title: "Fix the flaky test", mode: "workspace", workspaceId: "w1", streaming: false },
    { sessionId: "s3", threadId: "t3", title: "A chat", mode: "chat", streaming: false },
  ];
  const props = baseProps({
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, busy: false, capabilities: new Set(),
      sessions, workspaces: [{ id: "w1", name: "Payments", path: "/w" }],
    },
  });
  function Harness() {
    const [message, setMessage] = useState("");
    return createElement(ComposerDock, { ...props, message, setMessage });
  }
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(Harness)); });
  try {
    act(() => tree.root.findByType(TextInput).props.onFocus());
    act(() => tree.root.findByType(TextInput).props.onChangeText("#"));
    const picker = tree.root.findByType(SessionPicker);
    // One recency-ordered list: the chat and the workspace conversation in the
    // order they were last used (both undated here, so the id breaks the tie),
    // each naming its workspace — and the conversation being composed in (s1)
    // is not offered.
    expect(picker.props.sessions.map((option: { workspace: { name: string } | null }) => option.workspace?.name ?? null))
      .toEqual(["Payments", null]);
    expect(picker.props.sessions.map((option: { sessionId: string }) => option.sessionId))
      .toEqual(["s2", "s3"]);
    act(() => picker.props.onSelect({ sessionId: "s2", title: "Fix the flaky test" }));
    // The draft shows the compact token, the way the desktop's pill reads.
    expect(tree.root.findByType(TextInput).props.value)
      .toBe("#Fix the flaky test ");
    expect(tree.root.findAllByType(SessionPicker)).toHaveLength(0);
  } finally {
    act(() => tree.unmount());
  }
});

test("the / menu offers the conversation reference, which opens the # menu", () => {
  // On a phone `#` has no key in reach (it is on the keyboard's symbol page)
  // while `/` has a button, so without this row the reference is unreachable in
  // practice. Tapping it must leave `#` in the draft and show the list.
  const sessions = [
    { sessionId: "s2", threadId: "t2", title: "Fix the flaky test", mode: "workspace", workspaceId: "w1", streaming: false },
  ];
  const props = baseProps({
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, busy: false, capabilities: new Set(),
      sessions, workspaces: [{ id: "w1", name: "Payments", path: "/w" }],
    },
  });
  function Harness() {
    const [message, setMessage] = useState("");
    return createElement(ComposerDock, { ...props, message, setMessage });
  }
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(Harness)); });
  try {
    act(() => tree.root.findByType(TextInput).props.onFocus());
    const slashButton = tree.root.findAll(node =>
      node.props.accessibilityLabel === "skills.choose" && node.props.onPress)[0]!;
    act(() => slashButton.props.onPress());
    const picker = tree.root.findByType(SkillPicker);
    // The action reaches the picker's own menu, searchable by the words a user
    // would type for it.
    const action = picker.props.actions.find((item: { id: string }) => item.id === "reference");
    expect(action).toMatchObject({ label: "chat.referenceConversation", insert: "#" });
    act(() => picker.props.onActionSelect(action));
    expect(tree.root.findByType(TextInput).props.value).toBe("#");
    expect(tree.root.findAllByType(SkillPicker)).toHaveLength(0);
    expect(tree.root.findByType(SessionPicker).props.sessions.map(
      (option: { sessionId: string }) => option.sessionId,
    )).toEqual(["s2"]);
  } finally {
    act(() => tree.unmount());
  }
});

test("the reference row is absent when there is nothing to reference", () => {
  // A row that opens an empty list is a dead end; with no other conversation in
  // the catalogue the menu offers nothing at all.
  const props = baseProps({
    remote: {
      draft: true, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, busy: false, capabilities: new Set(), sessions: [], workspaces: [],
    },
  });
  function Harness() {
    const [message, setMessage] = useState("");
    return createElement(ComposerDock, { ...props, message, setMessage });
  }
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(Harness)); });
  try {
    act(() => tree.root.findByType(TextInput).props.onFocus());
    act(() => tree.root.findAll(node =>
      node.props.accessibilityLabel === "skills.choose" && node.props.onPress)[0]!.props.onPress());
    const picker = tree.root.findByType(SkillPicker);
    expect(picker.props.actions.some((item: { id: string }) => item.id === "reference")).toBe(false);
  } finally {
    act(() => tree.unmount());
  }
});

test("both languages define the history retry label", () => {
  expect(resources.en.translation.common.retry).toBe("Retry");
  expect(resources.zh.translation.common.retry).toBe("重试");
});

/** The props every case below needs; a test overrides just what it asserts. */
function baseProps(overrides: Record<string, unknown> = {}) {
  return {
    message: "", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    // The draft's conversation references (see `useComposerDraft`): the tests
    // that exercise `#` override these.
    sessionRefs: {}, rememberSessionRef: jest.fn(),
    supportsImages: true, activeModelLabel: "model", t: (key: string) => key,
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, busy: false, abort: jest.fn(), capabilities: new Set(),
    },
    openAttachmentMenu: jest.fn(), send: jest.fn(async () => {}), atLatest: true,
    scrollToLatest: jest.fn(), pendingApprovals: [], approvalSubmitting: null,
    approvalError: null, decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(),
    ...overrides,
  } as unknown as ComponentProps<typeof ComposerDock>;
}

function mountDock(overrides: Record<string, unknown> = {}) {
  const props = baseProps(overrides);
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(ComposerDock, props)); });
  const pressable = (label: string) => tree.root.findAll(node =>
    node.props.accessibilityLabel === label && typeof node.props.onPress === "function")[0];
  // The `/` menu is focus-gated (`useSkillCompletion` only computes a query
  // while the input is focused), so a test that expects the picker has to put
  // the caret in the field first — mounting alone leaves it closed.
  const focusComposer = () => act(() => tree.root.findByType(TextInput).props.onFocus());
  return { props, tree, pressable, focusComposer, unmount: () => act(() => tree.unmount()) };
}

test.each(["delivered", "refused", "unknown"])("a late keyboard rewrite cannot change the draft after a send (%s)", async outcome => {
  const prompt = "嗯，帮我把这两篇的实验流程，画一下。";
  const rewrite = "请画出两篇研究的实验流程。";
  let settle!: () => void;
  const sendMessage = jest.fn(async () => {
    await new Promise<void>(resolve => { settle = resolve; });
    if (outcome === "refused") throw new Error("session_busy");
    if (outcome === "unknown") throw Object.assign(new Error("not_connected"), { commandId: "pending" });
  });
  const props = baseProps();
  const remote = {
    ...props.remote, sendMessage, timeline: emptyTimeline(), timelinePending: false,
    timelineSyncStatus: "idle" as const, timelineError: null, canLoadOlderTimeline: false,
    loadingOlderTimeline: false, olderHistoryFailed: false, historyBackfillTruncated: false,
  };
  function Harness() {
    const [message, setMessage] = useState(prompt);
    const { send, delivery } = useSendMessage({
      remote, message, setMessage, t: props.t, streaming: false,
      attachments: props.attachments, setAttachments: props.setAttachments, setTransferProgress: jest.fn(),
    });
    return createElement(ComposerDock, {
      ...props, message, setMessage, delivery, send: () => send(),
      remote: { ...props.remote, busy: delivery.status === "sending", streaming: delivery.status === "delivered" },
    });
  }
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(Harness)); });
  const input = () => tree.root.findByType(TextInput);
  try {
    act(() => input().props.onFocus());
    const oldChange = input().props.onChangeText;
    act(() => input().props.onSubmitEditing());
    expect(sendMessage).toHaveBeenCalledWith(prompt, [], expect.any(Function), undefined);
    expect(input().props.editable).toBe(false);
    // The IME can finish composition even after the field has become read-only.
    act(() => input().props.onChangeText(rewrite));
    await act(async () => settle());
    expect(input().props.value).toBe(outcome === "delivered" ? "" : prompt);
    expect(input().props.editable).toBe(true);

    // A callback already queued by the old field must not replace a real follow-up.
    act(() => input().props.onFocus());
    act(() => input().props.onChangeText("再补上样本量。"));
    act(() => oldChange(rewrite));
    expect(input().props.value).toBe("再补上样本量。");
    expect(sendMessage).toHaveBeenCalledTimes(1);
  } finally { act(() => tree.unmount()); }
});

test("the suggestion card's buttons reach the screen's callbacks", () => {
  // The card is rendered by the dock, but the *policy* lives in ChatScreen:
  // the dock only forwards. A dropped arrow here leaves the card's buttons
  // inert with no test failing.
  const onInstallSkill = jest.fn();
  const onDismissSkill = jest.fn();
  const suggestion = {
    skill: { name: "future-web", description: "search the web" },
    draft: "search the web",
  };
  const { tree, unmount } = mountDock({
    skillSuggestion: suggestion, skillInstalling: true,
    onInstallSkill, onDismissSkill,
  });
  try {
    const card = tree.root.findByType(SkillSuggestionCard);
    expect(card.props.installing).toBe(true);
    expect(card.props.suggestion).toBe(suggestion);
    act(() => card.props.onInstall());
    expect(onInstallSkill).toHaveBeenCalledTimes(1);
    act(() => card.props.onDismiss());
    expect(onDismissSkill).toHaveBeenCalledTimes(1);
  } finally {
    unmount();
  }
});

test("the suggestion card's buttons are optional, so a caller that omits them does not throw", () => {
  const { tree, unmount } = mountDock({
    skillSuggestion: { skill: { name: "future-web", description: "" }, draft: "x" },
  });
  try {
    const card = tree.root.findByType(SkillSuggestionCard);
    // No `onInstallSkill` / `onDismissSkill` were passed: the dock is used
    // read-only in some hosts, and pressing must be a no-op rather than a crash.
    expect(() => act(() => card.props.onInstall())).not.toThrow();
    expect(() => act(() => card.props.onDismiss())).not.toThrow();
  } finally {
    unmount();
  }
});

test("the skill picker's details toggle opens on one tap and closes on the second", () => {
  const { tree, focusComposer, unmount } = mountDock({
    message: "/web",
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, busy: false, abort: jest.fn(),
      capabilities: new Set(["skills_v1"]), listSkills: jest.fn(async () => []),
    },
  });
  try {
    focusComposer();
    const picker = tree.root.findByType(SkillPicker);
    const skill = { name: "future-web", description: "search the web" };
    act(() => picker.props.onShowDetails(skill));
    expect(tree.root.findByType(SkillDetailsDialog).props.skill).toMatchObject({ name: "future-web" });
    // The picker's row is told which skill is open so it can show it as
    // expanded; that flag is part of the same state, so it has to move with it.
    expect(tree.root.findByType(SkillPicker).props.detailsName).toBe("future-web");
    // Tapping the same skill again closes it: the toggle is what makes the
    // name row do something other than re-open a dialog that is already up.
    act(() => tree.root.findByType(SkillPicker).props.onShowDetails(skill));
    expect(tree.root.findByType(SkillDetailsDialog).props.skill).toBeNull();
    expect(tree.root.findByType(SkillPicker).props.detailsName).toBeNull();
    // A *different* skill replaces the open one rather than toggling it away.
    act(() => tree.root.findByType(SkillPicker).props.onShowDetails(skill));
    act(() => tree.root.findByType(SkillPicker).props.onShowDetails({ name: "other", description: "" }));
    expect(tree.root.findByType(SkillDetailsDialog).props.skill).toMatchObject({ name: "other" });
  } finally {
    unmount();
  }
});

test("the details dialog's own dismiss closes it, and an absent skill keeps it closed", () => {
  const { tree, focusComposer, unmount } = mountDock({ message: "/web", remote: {
    draft: false, selectedSessionId: "s1", desktopOnline: true,
    connectionPresentation: { level: "connected" }, models: [], modelId: "model",
    streaming: false, busy: false, abort: jest.fn(),
    capabilities: new Set(["skills_v1"]), listSkills: jest.fn(async () => []),
  } });
  try {
    focusComposer();
    expect(tree.root.findByType(SkillDetailsDialog).props.skill).toBeNull();
    const picker = tree.root.findByType(SkillPicker);
    act(() => picker.props.onShowDetails({ name: "future-web", description: "d" }));
    act(() => tree.root.findByType(SkillDetailsDialog).props.onClose());
    expect(tree.root.findByType(SkillDetailsDialog).props.skill).toBeNull();
  } finally {
    unmount();
  }
});

test("removing an attachment deletes its temporary file and drops only that row", () => {
  const removal = jest.fn();
  const attachment = (name: string) => ({
    localUri: `file:///cache/${name}`, name, mimeType: "image/jpeg",
    kind: "image" as const, originalSize: 10, transferSize: 10, temporary: true,
  });
  const setAttachments = jest.fn((update: unknown) => removal(update));
  const { tree, unmount } = mountDock({
    attachments: [attachment("a.png"), attachment("b.png"), attachment("c.png")],
    setAttachments,
  });
  const deleteTemporary = jest.mocked(deleteTemporaryAttachment);
  try {
    // The middle row: a filter keyed on the wrong index would drop the wrong
    // file, and an off-by-one here is invisible unless the *identity* is
    // asserted rather than the count. The label is bare because the test's `t`
    // returns the key; the rows are told apart by position.
    const removes = tree.root.findAll(node =>
      node.props.accessibilityLabel === "attachment.remove" && typeof node.props.onPress === "function");
    expect(removes).toHaveLength(3);
    act(() => removes[1]!.props.onPress());
    expect(setAttachments).toHaveBeenCalledTimes(1);
    const next = removal.mock.calls[0]![0] as (current: unknown[]) => unknown[];
    const current = [attachment("a.png"), attachment("b.png"), attachment("c.png")];
    const kept = next(current) as { name: string }[];
    // React may replay an updater; filesystem work must not replay with it.
    expect(next(current)).toEqual(kept);
    expect(kept.map(item => item.name)).toEqual(["a.png", "c.png"]);
    // The row's own local copy is deleted, and only that one: the other two
    // must stay on disk for the send that follows.
    expect(deleteTemporary).toHaveBeenCalledTimes(1);
    expect(deleteTemporary).toHaveBeenCalledWith(current[1]);
  } finally {
    unmount();
  }
});

test("images the model cannot take are called out on the pending row and above the composer", () => {
  const image = {
    localUri: "file:///cache/a.png", name: "a.png", mimeType: "image/png",
    kind: "image" as const, originalSize: 10, transferSize: 10,
  };
  const text = {
    localUri: "file:///cache/a.txt", name: "a.txt", mimeType: "text/plain",
    kind: "file" as const, originalSize: 4, transferSize: 4,
  };
  const shown = (tree: ReactTestRenderer, key: string) =>
    tree.root.findAllByType(Text).some(node => node.props.children === key);
  const withImage = mountDock({ attachments: [image], supportsImages: false });
  try {
    // Both the row's warning icon and the composer-level line: the user has to
    // see it before sending, not after the desktop rejects the message.
    expect(withImage.tree.root.findAllByType(CircleAlert).length).toBeGreaterThan(0);
    expect(shown(withImage.tree, "attachment.imagesUnsupported")).toBe(true);
  } finally {
    withImage.unmount();
  }
  const filesOnly = mountDock({ attachments: [text], supportsImages: false });
  try {
    // A non-image attachment is unaffected by the image capability, so the
    // warning must not appear for it.
    expect(shown(filesOnly.tree, "attachment.imagesUnsupported")).toBe(false);
  } finally {
    filesOnly.unmount();
  }
  const supported = mountDock({ attachments: [image], supportsImages: true });
  try {
    expect(shown(supported.tree, "attachment.imagesUnsupported")).toBe(false);
  } finally {
    supported.unmount();
  }
});

// What the selector shows is the effort the conversation actually runs at. The
// host clamps a level the selected model no longer offers, so displaying the
// stored one would claim an effort the run does not have.
test("the thinking selector shows the model's own starting level for a stored one it dropped", () => {
  const props = {
    message: "", setMessage: jest.fn(), attachments: [], setAttachments: jest.fn(),
    supportsImages: true, activeModelLabel: "Pro", t: (key: string) => key,
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" },
      // The model narrowed its levels after "high" was stored for this session.
      models: [{ id: "pro", provider: "future", thinkingLevels: ["default", "off", "low"], defaultThinkingLevel: "default" }],
      modelId: "future/pro", thinkingLevel: "high", streaming: false, abort: jest.fn(),
    },
    openAttachmentMenu: jest.fn(), send: jest.fn(), atLatest: true, scrollToLatest: jest.fn(),
    pendingApprovals: [], approvalSubmitting: null, approvalError: null,
    decideApproval: jest.fn(), selectorOpen: false, setSelectorOpen: jest.fn(),
  } as unknown as ComponentProps<typeof ComposerDock>;
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(ComposerDock, props as never)); });
  try {
    const thinking = () => tree.root.findAll(node => typeof node.props.accessibilityLabel === "string"
      && node.props.accessibilityLabel.startsWith("chat.model: "))[0]!;
    expect(thinking().props.accessibilityLabel).toBe("chat.model: Pro, chat.thinkingLevel: default");
    expect(tree.root.findAllByType(Text).some(node => node.props.children === "thinking.high")).toBe(false);

    // A level the model does offer is shown as itself.
    act(() => { tree.update(createElement(ComposerDock, { ...props, remote: { ...props.remote, thinkingLevel: "low" } } as never)); });
    expect(thinking().props.accessibilityLabel).toBe("chat.model: Pro, chat.thinkingLevel: low");
  } finally {
    act(() => tree.unmount());
  }
});

test("a streaming draft's send slot asks the queue question, and both rows reach the screen", async () => {
  const send = jest.fn(async () => true);
  const abort = jest.fn(async () => {});
  const { tree, pressable, unmount } = mountDock({
    message: "下一条",
    send,
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: true, busy: false, abort, capabilities: new Set(),
    },
  });
  try {
    // Something is in the field, so the slot can no longer be only "stop".
    expect(pressable("chat.stop")).toBeUndefined();
    expect(pressable("chat.send")).toBeUndefined();
    const choose = pressable("chat.chooseSend")!;
    act(() => choose.props.onPress());
    expect(tree.root.findByType(SendChoiceSheet).props.open).toBe(true);

    // Handing it to the session is a plain send: the row names the busy policy
    // itself, so the send does not depend on this screen's streaming flag, and
    // nothing is held here.
    act(() => tree.root.findByType(SendChoiceSheet).props.onSend());
    expect(send).toHaveBeenCalledWith({ busyPolicy: "enqueue_coalescing" });
    expect(tree.root.findByType(SendChoiceSheet).props.open).toBe(false);
    expect(abort).not.toHaveBeenCalled();

    // The interrupt row hands the message over first and ends the run second:
    // the prompt is the session's either way, so a stop that won a race cannot
    // leave the paragraph behind in the field.
    act(() => pressable("chat.chooseSend")!.props.onPress());
    await act(async () => tree.root.findByType(SendChoiceSheet).props.onInterruptAndSend());
    expect(send).toHaveBeenCalledTimes(2);
    expect(send).toHaveBeenLastCalledWith({ busyPolicy: "enqueue_coalescing" });
    expect(abort).toHaveBeenCalledTimes(1);
    expect(send.mock.invocationCallOrder[1]!).toBeLessThan(
      abort.mock.invocationCallOrder[0]!,
    );
  } finally {
    unmount();
  }
});

test("a reply in flight does not keep a photo out of the queue", () => {
  // The paperclip used to lock while a reply streamed, from when a send during a
  // run could only be a refusal. A send now goes into the session's queue, so
  // the control that adds the files has to stay open with the rest of the
  // composer — a text-only draft could be queued and a photo draft could not.
  const openAttachmentMenu = jest.fn();
  const send = jest.fn(async () => true);
  const props = baseProps({
    message: "",
    send,
    openAttachmentMenu,
    attachments: [{
      localUri: "file:///photo.jpg", name: "photo.jpg", kind: "image",
      mimeType: "image/jpeg", originalSize: 100, transferSize: 100,
    }],
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: true, busy: false, abort: jest.fn(), capabilities: new Set(),
      fileTransferSupported: true,
    },
  });
  let tree!: ReactTestRenderer;
  act(() => { tree = create(createElement(ComposerDock, props)); });
  const pressable = (label: string) => tree.root.findAll(node =>
    node.props.accessibilityLabel === label && typeof node.props.onPress === "function")[0];
  try {
    const paperclip = pressable("attachment.add")!;
    expect(paperclip.props.disabled).toBe(false);
    act(() => paperclip.props.onPress());
    expect(openAttachmentMenu).toHaveBeenCalledTimes(1);

    // The photo alone is a draft: the slot is the queue question, and handing it
    // over names the busy policy exactly as a text draft does.
    expect(pressable("chat.stop")).toBeUndefined();
    act(() => pressable("chat.chooseSend")!.props.onPress());
    act(() => tree.root.findByType(SendChoiceSheet).props.onSend());
    expect(send).toHaveBeenCalledWith({ busyPolicy: "enqueue_coalescing" });

    // The short send/upload phase still locks it: a second pick there would
    // fight the submission already in flight.
    act(() => { tree.update(createElement(ComposerDock, {
      ...props, remote: { ...props.remote, busy: true },
    })); });
    expect(pressable("attachment.add")!.props.disabled).toBe(true);

    // A host with no file transfer never offers the picker at all.
    act(() => { tree.update(createElement(ComposerDock, {
      ...props, remote: { ...props.remote, busy: false, fileTransferSupported: false },
    })); });
    expect(pressable("attachment.add")!.props.disabled).toBe(true);
  } finally {
    act(() => tree.unmount());
  }
});

test("an interrupt whose send was refused leaves the run alone", async () => {
  // The draft is back in the field and the reader still has it: stopping the
  // reply on top of a message that never left costs them both.
  const send = jest.fn(async () => false);
  const abort = jest.fn(async () => {});
  const { tree, pressable, unmount } = mountDock({
    message: "下一条",
    send,
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: true, busy: false, abort, capabilities: new Set(),
    },
  });
  try {
    act(() => pressable("chat.chooseSend")!.props.onPress());
    await act(async () => tree.root.findByType(SendChoiceSheet).props.onInterruptAndSend());
    expect(send).toHaveBeenCalledTimes(1);
    expect(abort).not.toHaveBeenCalled();
    // The sheet is closed either way: the reader's choice was acted on, and the
    // send's own refusal is what speaks (a toast, and the draft back).
    expect(tree.root.findByType(SendChoiceSheet).props.open).toBe(false);
  } finally {
    unmount();
  }
});

test("an empty field while the reply streams is the stop control, whatever the queue holds", async () => {
  const abort = jest.fn(async () => {});
  const { pressable, unmount } = mountDock({
    message: "",
    queueItems: [{ attachmentCount: 0, content: "held", id: "q1" }],
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: true, busy: false, abort, capabilities: new Set(),
    },
  });
  try {
    // The waiting row runs at the turn boundary on the session's own schedule, so
    // there is nothing for the stop button to carry along with it.
    expect(pressable("chat.chooseSend")).toBeUndefined();
    expect(pressable("chat.stopAndSendQueue")).toBeUndefined();
    await act(async () => pressable("chat.stop")!.props.onPress());
    expect(abort).toHaveBeenCalledTimes(1);
  } finally {
    unmount();
  }
});

test("the queue panel shows what is waiting and its three verbs reach the screen", () => {
  const onQueueUpdate = jest.fn();
  const onQueueRemove = jest.fn();
  const onQueueRelease = jest.fn();
  const { tree, unmount } = mountDock({
    message: "",
    queueItems: [
      { content: "顺手把这个也改了", id: "run_a" },
      { content: "", id: "run_b", parked: true },
    ],
    onQueueRemove,
    onQueueRelease,
    onQueueUpdate,
  });
  try {
    const panel = tree.root.findByType(SendQueuePanel);
    expect(panel.props.items.map((item: { id: string }) => item.id)).toEqual(["run_a", "run_b"]);
    // The room an open list may take is measured here, where the screen and the
    // keyboard are known, not left to the panel's own default.
    expect(panel.props.maxListHeight).toBe(sendQueueListHeight(844, 0));
    act(() => panel.props.onUpdate("run_a", "改好了"));
    expect(onQueueUpdate).toHaveBeenCalledWith("run_a", "改好了");
    act(() => panel.props.onRemove("run_b"));
    expect(onQueueRemove).toHaveBeenCalledWith("run_b");
    // A parked row is the one the reader can start by hand.
    act(() => panel.props.onRelease("run_b"));
    expect(onQueueRelease).toHaveBeenCalledWith("run_b");
  } finally {
    unmount();
  }
});

/**
 * A waiting message's files are the row's, not a mystery: the panel draws them,
 * opens one the way the transcript would, takes one off, and offers to add more.
 * A desktop that does not report them gets no file controls (a removal there
 * would drop files the phone cannot see).
 */
test("a waiting row's files can be opened, removed and added from the panel", () => {
  const onQueuePreviewAttachment = jest.fn();
  const onQueueRemoveAttachment = jest.fn();
  const onQueueAddAttachments = jest.fn();
  const photo = { kind: "image", name: "shot.png", path: "/Users/x/shot.png", size: 2048 };
  const { tree, unmount } = mountDock({
    message: "",
    queueItems: [
      { attachments: [photo], content: "看这张", id: "run_a" },
      { content: "旧桌面", id: "run_b" },
      { attachments: [], content: "只有文字", id: "run_c" },
    ],
    onQueueAddAttachments,
    onQueuePreviewAttachment,
    onQueueRemoveAttachment,
  });
  // Host elements only for counting: a Pressable's testID lands on its composite
  // wrapper and its host node both, but only the wrapper carries `onPress`.
  const host = (testID: string) => tree.root.findAll(
    node => node.props.testID === testID && typeof node.type === "string",
  );
  const pressable = (testID: string) => tree.root.findAll(
    node => node.props.testID === testID && typeof node.props.onPress === "function",
  )[0]!;
  try {
    // Three rows is a long queue: the panel opens as its header, and the rows
    // (and the file controls on them) are behind one tap.
    act(() => pressable("send-queue-toggle").props.onPress());
    expect(host("send-queue-attachments")).toHaveLength(2);

    const preview = pressable("send-queue-attachment-preview");
    expect(preview.props.accessibilityLabel).toBe("chat.queue.previewAttachment");
    act(() => preview.props.onPress());
    expect(onQueuePreviewAttachment).toHaveBeenCalledWith(photo);

    const remove = pressable("send-queue-attachment-remove");
    act(() => remove.props.onPress());
    expect(onQueueRemoveAttachment).toHaveBeenCalledWith("run_a", photo.path);

    // Both a row with files and a text-only row offer the add control; the row
    // whose desktop never reported its files does not.
    expect(host("send-queue-attachment-add")).toHaveLength(2);
    act(() => pressable("send-queue-attachment-add").props.onPress());
    expect(onQueueAddAttachments).toHaveBeenCalledWith("run_a");

    // The editor's file warning is about the unreported row only: the others can
    // keep their files through a text edit.
    const edits = tree.root.findAll(
      node => node.props.testID === "send-queue-edit" && typeof node.props.onPress === "function",
    );
    act(() => edits[0]!.props.onPress());
    expect(tree.root.findAll(node => node.props.children === "chat.queue.editDropsFiles")).toHaveLength(0);
    act(() => edits[1]!.props.onPress());
    expect(
      tree.root.findAll(node => node.props.children === "chat.queue.editDropsFiles").length,
    ).toBeGreaterThan(0);
  } finally {
    unmount();
  }
});

/**
 * The header states what will happen to these rows. Rows that run at the turn
 * boundary are sent as one message when the reply ends; a row the session parked
 * never will be, so promising the merge there would explain nothing about why the
 * queue is still sitting there (measured 2026-11-05: four parked rows under a
 * header saying they would be merged and sent).
 */
test("the queue header promises the merge only while nothing is parked", () => {
  const hint = (tree: ReturnType<typeof mountDock>["tree"]) =>
    tree.root.findAllByProps({ testID: "send-queue-hint" })[0]!.props.children;

  const fresh = mountDock({
    message: "",
    queueItems: [{ content: "held", id: "run_a" }],
  });
  try {
    expect(hint(fresh.tree)).toBe("chat.queue.hint");
  } finally {
    fresh.unmount();
  }

  const parked = mountDock({
    message: "",
    queueItems: [
      { content: "held", id: "run_a" },
      { content: "", id: "run_b", parked: true },
    ],
  });
  try {
    expect(hint(parked.tree)).toBe("chat.queue.hintParked");
  } finally {
    parked.unmount();
  }
});

/**
 * A row can leave the desktop's queue without this screen asking; the sentence
 * about it is drawn by the dock, not the panel, because it matters most once the
 * panel is empty and gone.
 */
test("says why a row left the queue even when nothing is waiting", () => {
  const { tree, unmount } = mountDock({
    message: "",
    queueItems: [],
    queueNotice: "A waiting message was folded into the turn that just ran.",
  });
  try {
    const notice = tree.root.findAllByProps({ testID: "send-queue-notice" })[0]!;
    expect(notice.props.children).toContain("folded into the turn");
    expect(tree.root.findAllByType(SendQueuePanel)).toHaveLength(0);
  } finally {
    unmount();
  }
});


/**
 * The phone has no in-editor pill: an RN field is a native `textarea`, so a
 * `futureos-choice` answer rides in a chip row above it (design
 * `docs/design/choice-cards.zh-CN.md` §5.7). The point of these cases is that the
 * answer is *draft content* — the gates the composer already reads must count it,
 * or "pick one and send without typing" is unreachable (§5.4, requirement d).
 */
const ANSWER = pickChoiceOption(choiceAnswerFromCard({
  mode: "single",
  options: [
    { description: "按 Dreher 2025 的样本量重算置信区间", id: "forest", label: "重画森林图" },
    { id: "flow", label: "补一张实验流程图" },
  ],
  title: "接下来做哪一件？",
  type: "choiceCard",
}), "forest");

/** The send button in the idle toolbar. */
function sendButton(tree: ReactTestRenderer) {
  return tree.root.findAll(node =>
    node.props.accessibilityLabel === "chat.send" && typeof node.props.onPress === "function")[0];
}

test("an answer alone makes the send button live, and dropping it makes it dead again", () => {
  // Requirement (d): nothing typed, nothing attached, one option picked.
  const withAnswer = mountDock({ choice: ANSWER, onChangeChoice: jest.fn() });
  try {
    expect(sendButton(withAnswer.tree)!.props.disabled).toBe(false);
    expect(sendButton(withAnswer.tree)!.props.accessibilityState).toMatchObject({ disabled: false });
  } finally {
    withAnswer.unmount();
  }

  const without = mountDock({ choice: null, onChangeChoice: jest.fn() });
  try {
    expect(sendButton(without.tree)!.props.disabled).toBe(true);
  } finally {
    without.unmount();
  }
});

test("the answer also counts as a draft, so a running reply offers what sending means", () => {
  // `hasDraft` is the other reading of "there is something to send": while a run
  // streams it is what turns the send slot into the queue/interrupt question.
  const { tree, unmount } = mountDock({
    choice: ANSWER,
    onChangeChoice: jest.fn(),
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: true, busy: false, abort: jest.fn(), capabilities: new Set(),
    },
  });
  try {
    expect(tree.root.findAll(node =>
      node.props.accessibilityLabel === "chat.chooseSend" && typeof node.props.onPress === "function")).toHaveLength(1);
  } finally {
    unmount();
  }
});

test("a multi-choice answer's pick reads `、`-joined, and zero ticks draws no chip", () => {
  // Multi's format is the card's own: two ticks are one label, not two chips.
  const both = { ...ANSWER, mode: "multi" as const, options: ANSWER.options, selectedIds: ["forest", "flow"] };
  const withBoth = mountDock({ choice: both, onChangeChoice: jest.fn() });
  try {
    const chip = withBoth.tree.root.findAllByProps({ testID: "composer-choice-chip" })[0]!;
    const words = chip.findAllByType(Text)
      .map(node => [node.props.children].flat().filter(child => typeof child === "string").join(""));
    expect(words).toContain("重画森林图、补一张实验流程图");
  } finally {
    withBoth.unmount();
  }

  // Zero ticks is no answer (§7, §5.7): nothing to name, so no chip and no row —
  // a chip would print the question and claim the reader had answered it.
  const unpicked = { ...both, selectedIds: [] as string[] };
  const without = mountDock({ choice: unpicked, onChangeChoice: jest.fn() });
  try {
    expect(without.tree.root.findAllByProps({ testID: "composer-choice-chip" })).toHaveLength(0);
    expect(without.tree.root.findAllByProps({ testID: "composer-choice-row" })).toHaveLength(0);
    expect(sendButton(without.tree)!.props.disabled).toBe(true);
  } finally {
    without.unmount();
  }
});

test("the chip names the question and the pick, and its × drops the answer", () => {
  const onChangeChoice = jest.fn();
  const { tree, pressable, unmount } = mountDock({ choice: ANSWER, onChangeChoice });
  try {
    const chip = tree.root.findAllByProps({ testID: "composer-choice-chip" })[0]!;
    const words = chip.findAllByType(Text)
      .map(node => [node.props.children].flat().filter(child => typeof child === "string").join(""));
    expect(words).toContain("接下来做哪一件？");
    expect(words).toContain("重画森林图");
    // The chip sits above the field, inside the dock: its row is drawn before the
    // field's own row in the composer's child order.
    const row = tree.root.findAllByProps({ testID: "composer-choice-row" })[0]!;
    const field = tree.root.findByType(TextInput);
    expect(row.parent!.children.indexOf(row)).toBeLessThan(field.parent!.children.indexOf(field));
    // One ink for both acts (§5.7.1): the pencil's label and the × 's differ only in
    // the verb they name.
    expect(pressable("choice.chip.change")!.props.accessibilityRole).toBe("button");
    act(() => pressable("choice.chip.remove")!.props.onPress());
    expect(onChangeChoice).toHaveBeenCalledWith(null);
  } finally {
    unmount();
  }
});

test("the pencil opens the sheet, and a pick replaces the pick without touching the text", () => {
  const onChangeChoice = jest.fn();
  const setMessage = jest.fn();
  const { tree, pressable, unmount } = mountDock({
    choice: ANSWER,
    onChangeChoice,
    message: "顺便把图例挪到右下",
    setMessage,
  });
  try {
    expect(tree.root.findByType(ChoiceSheet).props.open).toBe(false);
    act(() => pressable("choice.chip.change")!.props.onPress());
    expect(tree.root.findByType(ChoiceSheet).props.open).toBe(true);
    expect(tree.root.findByType(ChoiceSheet).props.answer).toEqual(ANSWER);

    // Picking writes the draft's answer and nothing else: the reader's own words
    // are the composer's, not the sheet's.
    act(() => tree.root.findByType(ChoiceSheet).props.onPick("flow"));
    expect(onChangeChoice).toHaveBeenCalledTimes(1);
    expect((onChangeChoice.mock.calls[0]![0] as typeof ANSWER).selectedIds).toEqual(["flow"]);
    expect(setMessage).not.toHaveBeenCalled();
    // A single-choice pick is the whole act, so the sheet closes on it.
    expect(tree.root.findByType(ChoiceSheet).props.open).toBe(false);
  } finally {
    unmount();
  }
});

test("a multi-choice sheet stays open so several can be ticked", () => {
  const multi = pickChoiceOption(choiceAnswerFromCard({
    mode: "multi",
    options: [{ id: "a", label: "甲" }, { id: "b", label: "乙" }],
    title: "要做哪些？",
    type: "choiceCard",
  }), "a");
  const onChangeChoice = jest.fn();
  const { tree, pressable, unmount } = mountDock({ choice: multi, onChangeChoice });
  try {
    act(() => pressable("choice.chip.change")!.props.onPress());
    act(() => tree.root.findByType(ChoiceSheet).props.onPick("b"));
    expect(tree.root.findByType(ChoiceSheet).props.open).toBe(true);
  } finally {
    unmount();
  }
});

/**
 * The signature that hands a changed answer upward.
 *
 * It takes the whole answer, not a list of ids: an id list cannot grow without
 * changing the signature again, and rebuilding the object from the row on every
 * change would drop whatever the caller knew and the row did not. The desktop
 * panel's `onUpdateChoice` takes the same object, so the two surfaces cannot
 * drift apart behind a shared name.
 */
test("hands a changed queued answer up as a whole object, not as ids", () => {
  const picked = {
    mode: "single" as const,
    options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张流程图" }],
    selectedIds: ["forest"],
    title: "接下来做哪一件？",
  };
  const onQueueUpdateChoice = jest.fn();
  // The other answer surface in this box: the draft the next send carries. A row's
  // chip must never reach it, or the same pick would be sent twice.
  const onChangeChoice = jest.fn();
  const { tree, unmount } = mountDock({
    message: "",
    queueItems: [{ choice: picked, content: "[接下来做哪一件？ → 重画森林图]", id: "run_a" }],
    onChangeChoice,
    onQueueUpdateChoice,
  });
  try {
    // The panel starts as its header line, so the row's chip is behind one tap.
    const toggle = tree.root.findAll(
      node => node.props.testID === "send-queue-toggle" && typeof node.props.onPress === "function",
    )[0]!;
    act(() => toggle.props.onPress());

    // The chip is the button that opens the row's options (§5.8.2).
    const chip = tree.root.findAll(
      node => node.props.testID === "send-queue-choice" && typeof node.props.onPress === "function",
    )[0]!;
    act(() => chip.props.onPress());

    // The sheet opens on the render that follows the tap, and the row inside it
    // is the card's own option — reached by its id, which is stable.
    const option = tree.root.findAll(
      node => node.props.testID === "choice-sheet-option-flow"
        && typeof node.props.onPress === "function",
    )[0]!;
    act(() => option.props.onPress());

    expect(onQueueUpdateChoice).toHaveBeenCalledTimes(1);
    const [id, answer] = onQueueUpdateChoice.mock.calls[0]!;
    expect(id).toBe("run_a");
    // An object with the card's question and every option — not `["flow"]`.
    expect(Array.isArray(answer)).toBe(false);
    expect(answer).toEqual({
      mode: "single",
      options: picked.options,
      selectedIds: ["flow"],
      title: "接下来做哪一件？",
    });
    // The pick went to the row behind the panel; the box's own draft was not
    // touched (both surfaces take the same answer shape, one tap apart).
    expect(onChangeChoice).not.toHaveBeenCalled();
  }
  finally {
    unmount();
  }
});

test("a queued answer whose last pick is unticked is never handed up", () => {
  // Zero ticks is no answer (§7), and the sheet is where a multi-choice answer is
  // edited. Handing `selectedIds: []` up would have the waiting message rewritten
  // to `[question → ]`; the sheet stays up instead of closing on a change that
  // cannot be made, and nothing goes to the host.
  const picked = {
    mode: "multi" as const,
    options: [{ id: "forest", label: "重画森林图" }, { id: "flow", label: "补一张流程图" }],
    selectedIds: ["flow"],
    title: "接下来做哪一件？",
  };
  const onQueueUpdateChoice = jest.fn();
  const { tree, unmount } = mountDock({
    message: "",
    queueItems: [{ choice: picked, content: "[接下来做哪一件？ → 补一张流程图]", id: "run_a" }],
    onQueueUpdateChoice,
  });
  try {
    const toggle = tree.root.findAll(
      node => node.props.testID === "send-queue-toggle" && typeof node.props.onPress === "function",
    )[0]!;
    act(() => toggle.props.onPress());
    const chip = tree.root.findAll(
      node => node.props.testID === "send-queue-choice" && typeof node.props.onPress === "function",
    )[0]!;
    act(() => chip.props.onPress());

    // Untick the only ticked row: the answer becomes empty.
    const option = tree.root.findAll(
      node => node.props.testID === "choice-sheet-option-flow"
        && typeof node.props.onPress === "function",
    )[0]!;
    act(() => option.props.onPress());

    expect(onQueueUpdateChoice).not.toHaveBeenCalled();
    // The sheet is still open on that row, so the reader can pick again.
    const sheetOptions = tree.root.findAll(
      node => typeof node.props.testID === "string"
        && node.props.testID.startsWith("choice-sheet-option-")
        && typeof node.props.onPress === "function",
    );
    expect(sheetOptions.length).toBeGreaterThan(0);
  }
  finally {
    unmount();
  }
});

test("closing the choice sheet drops the sheet and the waiting row's answer state", () => {
  const { tree, pressable, unmount } = mountDock({ choice: ANSWER, onChangeChoice: jest.fn() });
  try {
    act(() => pressable("choice.chip.change")!.props.onPress());
    expect(tree.root.findByType(ChoiceSheet).props.open).toBe(true);
    act(() => tree.root.findByType(ChoiceSheet).props.onClose());
    expect(tree.root.findByType(ChoiceSheet).props.open).toBe(false);
  } finally {
    unmount();
  }
});

test("a pick with no answer left to write changes nothing", () => {
  const onChangeChoice = jest.fn();
  const { props, tree, pressable, unmount } = mountDock({ choice: ANSWER, onChangeChoice });
  try {
    act(() => pressable("choice.chip.change")!.props.onPress());
    // The sheet is already open when the answer it was opened for goes away.
    act(() => { tree.update(createElement(ComposerDock, { ...props, choice: null })); });
    act(() => tree.root.findByType(ChoiceSheet).props.onPick("flow"));
    expect(onChangeChoice).not.toHaveBeenCalled();
  } finally {
    unmount();
  }
});

test("the send-choice sheet can be dismissed without sending", async () => {
  const send = jest.fn(async () => true);
  const { tree, pressable, unmount } = mountDock({
    message: "下一条",
    send,
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: true, busy: false, abort: jest.fn(async () => {}), capabilities: new Set(),
    },
  });
  try {
    act(() => pressable("chat.chooseSend")!.props.onPress());
    expect(tree.root.findByType(SendChoiceSheet).props.open).toBe(true);
    act(() => tree.root.findByType(SendChoiceSheet).props.onClose());
    expect(tree.root.findByType(SendChoiceSheet).props.open).toBe(false);
    expect(send).not.toHaveBeenCalled();
  } finally {
    unmount();
  }
});

test("D6: a connecting link disables sending even when the desktop is known online", () => {
  const send = jest.fn(async () => true);
  const { tree, pressable, unmount } = mountDock({
    message: "hello",
    send,
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connecting" }, models: [], modelId: "model",
      streaming: false, busy: false, abort: jest.fn(), capabilities: new Set(),
    },
  });
  try {
    expect(pressable("chat.send")!.props.disabled).toBe(true);
    expect(tree.root.findAll(node => node.props.testID === "composer-execution-status").length).toBeGreaterThan(0);
    expect(tree.root.findAll(node => node.props.testID === "composer-offline-cache").length).toBe(0);
    act(() => tree.root.findByType(TextInput).props.onSubmitEditing());
    expect(send).not.toHaveBeenCalled();
  } finally {
    unmount();
  }
});

test("D6: offline cached content stays readable, names its freshness and gives a send-disabled reason", () => {
  const send = jest.fn(async () => true);
  const { tree, pressable, unmount } = mountDock({
    message: "hello",
    send,
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: false,
      connectionPresentation: { level: "disconnected" }, models: [], modelId: "model",
      streaming: false, busy: false, abort: jest.fn(), capabilities: new Set(),
      timeline: { items: [{ id: "u1", kind: "message", role: "user", text: "Question" }] },
    },
  });
  try {
    expect(pressable("chat.send")!.props.disabled).toBe(true);
    expect(tree.root.findAll(node => node.props.testID === "composer-offline-cache").length).toBeGreaterThan(0);
    expect(tree.root.findAll(node => node.props.testID === "composer-disabled-reason").length).toBeGreaterThan(0);
    act(() => tree.root.findByType(TextInput).props.onSubmitEditing());
    expect(send).not.toHaveBeenCalled();
  } finally {
    unmount();
  }
});

test("D6: an unconfirmed delivery offers a status check and does not look like a confirmed send", () => {
  const onCheckDelivery = jest.fn();
  const send = jest.fn(async () => true);
  const { tree, pressable, unmount } = mountDock({
    message: "hello",
    send,
    delivery: { status: "unknown", commandId: "cmd-1" },
    timelineError: "timeout",
    onCheckDelivery,
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: true,
      connectionPresentation: { level: "connected" }, models: [], modelId: "model",
      streaming: false, busy: false, abort: jest.fn(), capabilities: new Set(),
    },
  });
  try {
    expect(tree.root.findAll(node => node.props.testID === "composer-delivery-unknown").length).toBeGreaterThan(0);
    expect(tree.root.findAllByType(Text).filter(node => node.props.children === "chat.executionDeliveryUnknown")).toHaveLength(1);
    const check = pressable("chat.checkDelivery");
    expect(check).toBeDefined();
    act(() => check!.props.onPress());
    expect(onCheckDelivery).toHaveBeenCalledTimes(1);
    expect(pressable("chat.send")!.props.disabled).toBe(true);
  } finally {
    unmount();
  }
});

test("D6: the approval card receives the offline state and partial failures are counted", () => {
  const decideApproval = jest.fn();
  const pendingApproval = {
    id: "a1", kind: "approval",
    payload: { approval_request_id: "a1", kind: "file_write", action: { tool: "write", category: "file_write", paths: ["/a"] } },
  };
  const { tree, unmount } = mountDock({
    pendingApprovals: [pendingApproval],
    decideApproval,
    remote: {
      draft: false, selectedSessionId: "s1", desktopOnline: false,
      connectionPresentation: { level: "disconnected" }, models: [], modelId: "model",
      streaming: false, busy: false, abort: jest.fn(), capabilities: new Set(),
      timeline: { items: [
        { id: "u1", kind: "message", role: "user", text: "Question" },
        { id: "a1", kind: "message", role: "assistant", text: "Partial result", segments: [
          { kind: "tool", id: "s1", tool: { name: "shell", complete: true, status: "failed" } },
        ] },
      ] },
    },
  });
  try {
    const card = (PendingApprovalCard as unknown as jest.Mock).mock.calls.at(-1)?.[0];
    expect(card?.offline).toBe(true);
    expect(tree.root.findAll(node => node.props.testID === "composer-partial-summary").length).toBeGreaterThan(0);
  } finally {
    unmount();
  }
});

test("the AI-generated content notice sits under the composer", () => {
  const { tree, unmount } = mountDock();
  try {
    const notice = tree.root.findByProps({ testID: "composer-ai-disclaimer" });
    expect(notice.props.children).toBe("chat.aiDisclaimer");
  } finally {
    unmount();
  }
});
