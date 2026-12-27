import { createElement, useEffect } from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { useSource, type SourceProps } from "../../features/council/Source";
import type { RemoteControls } from "../RemoteContext";

jest.mock("../../features/council/ui", () => ({
  Action: "Action",
  useInk: () => ({}),
  useStyles: () => ({}),
  useWords: () => (_zh: string, en: string) => en,
}));

const onOpenSession = jest.fn<ReturnType<SourceProps["onOpenSession"]>, Parameters<SourceProps["onOpenSession"]>>();
const closeConversation = jest.fn();
const refresh = jest.fn(async () => {});
let selected: string;
let epoch: number;
let source: ReturnType<typeof useSource>;
let tree: ReactTestRenderer;
function Visit({ fleetPairId }: { fleetPairId?: string }) {
  const remote = {
    desktops: [{ desktopId: "B", pairId: "B-pair" }], activeDesktopId: "B", desktopReadable: true,
    credentials: { expectedDesktopId: "B", pairId: "B-pair" }, connectionPresentation: { level: "connected" },
    selectedSessionId: selected, closeConversation, captureConversationOperation: () => {
      const captured = epoch;
      return () => captured === epoch;
    },
  } as unknown as RemoteControls;
  const current = useSource({ desktopId: "B", fleetPairId, remote, onOpenSession, renderChat: action => action, refresh, brief: true });
  useEffect(() => { source = current; }, [current]);
  return current.overlay;
}
const view = (fleetPairId?: string) => createElement(Visit, { fleetPairId });
beforeEach(() => {
  jest.useFakeTimers();
  jest.clearAllMocks();
  onOpenSession.mockResolvedValue(undefined);
  epoch = 0;
  selected = "";
});
afterEach(() => {
  act(() => tree.unmount());
  jest.useRealTimers();
});

test("only fleet visits pass the exact pairing and a revocable visit to the remote opener", async () => {
  await act(async () => { tree = create(view()); });
  await act(() => source.open("same"));
  expect(onOpenSession).toHaveBeenCalledWith("same");
  act(() => source.cancel());
  act(() => tree.update(view("B-pair")));
  for (const exit of ["cancel", "timeout", "leave"]) {
    await act(() => source.open("same"));
    expect(onOpenSession).toHaveBeenLastCalledWith("same", { desktopId: "B", pairId: "B-pair" }, expect.any(Function));
    const current = onOpenSession.mock.calls.at(-1)![2]!;
    expect(current()).toBe(true);
    for (const previous of onOpenSession.mock.calls.slice(1, -1)) expect(previous[2]!()).toBe(false);
    act(() => {
      if (exit === "cancel") source.cancel();
      if (exit === "timeout") jest.advanceTimersByTime(15_001);
      if (exit === "leave") tree.unmount();
    });
    expect(current()).toBe(false);
  }
  expect(closeConversation).not.toHaveBeenCalled();
});

test.each(["back", "leave", "notification", "wrong pairing"])("%s: close only the same fleet-owned conversation epoch", async exit => {
  const pair = exit === "wrong pairing" ? "retired" : "B-pair";
  await act(async () => { tree = create(view(pair)); });
  await act(() => source.open("same"));
  selected = "same";
  act(() => tree.update(view(pair)));
  expect(source.inChat).toBe(exit !== "wrong pairing");
  if (exit === "notification") {
    epoch++;
    act(() => tree.update(view(pair)));
  }
  if (exit === "back") act(() => tree.root.findByProps({ testID: "return-to-brief" }).props.onPress());
  act(() => tree.unmount());
  expect(onOpenSession.mock.calls[0]![2]!()).toBe(false);
  expect(closeConversation).toHaveBeenCalledTimes(exit === "back" || exit === "leave" ? 1 : 0);
});
